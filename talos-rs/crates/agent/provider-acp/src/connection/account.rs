use tokio::sync::watch;

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v2::schema;
use agent_client_protocol::{Agent, Error};
use serde::{Deserialize, Serialize};
use talos_agent::AgentResult;
use talos_error::TalosError;

use super::{Handle, Peer};

// The optional adapter extension carries identity fields as well. Decode only
// the fields needed to correlate a credential with the active ACP account.
#[derive(Clone, Debug, Serialize, Deserialize, agent_client_protocol::JsonRpcNotification)]
#[notification(method = "_auth/status_update")]
pub(super) struct AuthUpdate {
    #[serde(rename = "authStatus")]
    pub(super) status: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Credential {
    pub(crate) label: Option<String>,
    pub(crate) kind: String,
    account: Option<Plan>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Plan {
    plan: Option<String>,
}

impl Credential {
    pub(crate) fn plan(&self) -> Option<&str> {
        self.account.as_ref()?.plan.as_deref()
    }
}

pub(super) type AuthUpdates = watch::Sender<Option<Credential>>;

pub(crate) struct Authentication {
    pub(crate) state: schema::AuthState,
    pub(crate) accounts: Vec<schema::AuthAccount>,
    pub(crate) credential: Option<Credential>,
}

impl Handle {
    pub(crate) async fn authentication(&self) -> AgentResult<Option<Authentication>> {
        match &self.peer {
            Peer::V1(peer) if peer.capabilities.auth.status.is_some() => {
                let response = peer
                    .connection
                    .send_request(v1::AuthStatusRequest::new())
                    .block_task()
                    .await
                    .map_err(status_error)?;
                Ok(Some(Authentication {
                    state: match response.state {
                        v1::AuthState::Authenticated => schema::AuthState::Authenticated,
                        v1::AuthState::Unauthenticated => schema::AuthState::Unauthenticated,
                        v1::AuthState::NotRequired => schema::AuthState::NotRequired,
                        _ => schema::AuthState::Unknown,
                    },
                    accounts: Vec::new(),
                    credential: None,
                }))
            }
            Peer::V2(connection, init)
                if init
                    .capabilities
                    .auth
                    .as_ref()
                    .is_some_and(|a| a.status.is_some()) =>
            {
                let mut updates = self.auth_update.subscribe();
                let auth = self.read_auth(connection).await?;
                // A cold adapter can return unknown while its first read is in flight.
                // Retry once on a credential notification, even without quota support.
                if auth.state == schema::AuthState::Unknown {
                    match tokio::time::timeout(std::time::Duration::from_secs(2), updates.changed())
                        .await
                    {
                        Ok(Ok(())) => return self.read_auth(connection).await.map(Some),
                        Ok(Err(_)) => return Err(super::disconnected()),
                        Err(_) => {
                            return Err(TalosError::new(
                                talos_error::ErrorCode::Timeout,
                                "The provider authentication check timed out.",
                            ))
                        }
                    }
                }
                Ok(Some(auth))
            }
            _ => Ok(None),
        }
    }

    async fn read_auth(
        &self,
        connection: &agent_client_protocol::v2::ConnectionTo<Agent>,
    ) -> AgentResult<Authentication> {
        // Capture the extension in wire order. A later update may already
        // refer to a different account by the time the caller resumes.
        let updates = self.auth_update.clone();
        let (tx, ready) = tokio::sync::oneshot::channel();
        connection
            .send_request_to(Agent, schema::AuthStatusRequest::new())
            .on_receiving_result(async move |result| {
                let _ = tx.send(result.map_err(status_error).map(|response| {
                    if response.state == schema::AuthState::Unauthenticated {
                        updates.send_replace(None);
                    }
                    Authentication {
                        state: response.state,
                        accounts: response.accounts,
                        credential: updates.borrow().clone(),
                    }
                }));
                Ok(())
            })
            .map_err(status_error)?;
        ready.await.map_err(|_| super::disconnected())?
    }

    pub(crate) async fn quota(&self) -> AgentResult<Option<Vec<schema::QuotaPool>>> {
        match &self.peer {
            Peer::V2(connection, init) if init.capabilities.quota.is_some() => {
                let response = connection
                    .send_request_to(Agent, schema::QuotaStatusRequest::new())
                    .block_task()
                    .await
                    .map_err(status_error)?;
                Ok(Some(response.pools))
            }
            _ => Ok(None),
        }
    }
}

fn status_error(error: Error) -> TalosError {
    // Keep the SDK code for classification, never the account message or data.
    crate::sdk_error(Error::new(error.code, "Account status request failed"))
}

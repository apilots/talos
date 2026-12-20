use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v2::schema;
use agent_client_protocol::{Agent, Error};
use talos_agent::AgentResult;
use talos_error::TalosError;

use super::{Handle, Peer};

impl Handle {
    pub(crate) async fn authentication(&self) -> AgentResult<Option<schema::AuthState>> {
        match &self.peer {
            Peer::V1(peer) if peer.capabilities.auth.status.is_some() => {
                let response = peer
                    .connection
                    .send_request(v1::AuthStatusRequest::new())
                    .block_task()
                    .await
                    .map_err(status_error)?;
                Ok(Some(match response.state {
                    v1::AuthState::Authenticated => schema::AuthState::Authenticated,
                    v1::AuthState::Unauthenticated => schema::AuthState::Unauthenticated,
                    v1::AuthState::NotRequired => schema::AuthState::NotRequired,
                    _ => schema::AuthState::Unknown,
                }))
            }
            Peer::V2(connection, init)
                if init
                    .capabilities
                    .auth
                    .as_ref()
                    .is_some_and(|a| a.status.is_some()) =>
            {
                let response = connection
                    .send_request_to(Agent, schema::AuthStatusRequest::new())
                    .block_task()
                    .await
                    .map_err(status_error)?;
                Ok(Some(response.state))
            }
            _ => Ok(None),
        }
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

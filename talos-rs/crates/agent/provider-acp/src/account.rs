//! Read only the status fields advertised by this connection. Account identities,
//! provider-defined strings and diagnostic data stay out of the public response.

use agent_client_protocol::v2::schema;
use agent_client_protocol::{Agent, Error};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentQuotaMeter, AgentQuotaPool,
    AgentQuotaPoolState,
};

use crate::connection::Handle;

pub(crate) async fn status(handle: &Handle) -> AgentResult<AgentAccountStatus> {
    use crate::connection::Peer;
    if !handle.capabilities().account_status {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This ACP Agent does not support account status",
        ));
    }
    let (connection, init) = match &handle.peer {
        Peer::V1(peer) => {
            use agent_client_protocol::v1::schema::{AuthState, AuthStatusRequest};
            let response = peer
                .connection
                .send_request(AuthStatusRequest::new())
                .block_task()
                .await
                .map_err(status_error)?;
            let authentication = match response.state {
                AuthState::Authenticated => AgentAuthenticationState::Authenticated,
                AuthState::Unauthenticated => AgentAuthenticationState::Unauthenticated,
                AuthState::NotRequired => AgentAuthenticationState::NotRequired,
                _ => AgentAuthenticationState::Unknown,
            };
            return Ok(AgentAccountStatus {
                authentication: Some(authentication),
                quota: None,
            });
        }
        Peer::V2(connection, init) => (connection, init),
    };
    let capabilities = &init.capabilities;
    let authentication = if capabilities
        .auth
        .as_ref()
        .is_some_and(|auth| auth.status.is_some())
    {
        let response = connection
            .send_request_to(Agent, schema::AuthStatusRequest::new())
            .block_task()
            .await
            .map_err(status_error)?;
        Some(match response.state {
            schema::AuthState::Authenticated => AgentAuthenticationState::Authenticated,
            schema::AuthState::Unauthenticated => AgentAuthenticationState::Unauthenticated,
            schema::AuthState::NotRequired => AgentAuthenticationState::NotRequired,
            _ => AgentAuthenticationState::Unknown,
        })
    } else {
        None
    };
    let quota = if capabilities.quota.is_some() {
        let response = connection
            .send_request_to(Agent, schema::QuotaStatusRequest::new())
            .block_task()
            .await
            .map_err(status_error)?;
        Some(response.pools.into_iter().map(project_pool).collect())
    } else {
        None
    };
    Ok(AgentAccountStatus {
        authentication,
        quota,
    })
}

fn project_pool(pool: schema::QuotaPool) -> AgentQuotaPool {
    AgentQuotaPool {
        state: pool.state.map(|state| match state {
            schema::QuotaPoolState::Available => AgentQuotaPoolState::Available,
            schema::QuotaPoolState::Exhausted => AgentQuotaPoolState::Exhausted,
            schema::QuotaPoolState::Unavailable => AgentQuotaPoolState::Unavailable,
            _ => AgentQuotaPoolState::Unknown,
        }),
        meters: pool
            .meters
            .into_iter()
            .map(|meter| AgentQuotaMeter {
                window: meter.window,
                resets_at: meter.resets_at,
                used: meter.used,
                limit: meter.limit,
                remaining: meter.remaining,
                unit: meter.unit,
                used_percent: meter.used_percent,
            })
            .collect(),
    }
}

fn status_error(error: Error) -> TalosError {
    crate::sdk_error(Error::new(error.code, "Account status request failed"))
}

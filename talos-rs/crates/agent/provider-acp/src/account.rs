//! Read only the status fields advertised by this connection. Account identities,
//! provider-defined strings and diagnostic data stay out of the public response.

use agent_client_protocol::v2::schema;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentQuotaMeter, AgentQuotaPool,
    AgentQuotaPoolState,
};

use crate::connection::Handle;

pub(crate) async fn status(handle: &Handle) -> AgentResult<AgentAccountStatus> {
    if !handle.capabilities().account_status {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This ACP Agent does not support account status",
        ));
    }
    Ok(AgentAccountStatus {
        authentication: handle.authentication().await?.map(project_authentication),
        billing_mode: None,
        quota: handle
            .quota()
            .await?
            .map(|pools| pools.into_iter().map(project_pool).collect()),
    })
}

fn project_authentication(state: schema::AuthState) -> AgentAuthenticationState {
    match state {
        schema::AuthState::Authenticated => AgentAuthenticationState::Authenticated,
        schema::AuthState::Unauthenticated => AgentAuthenticationState::Unauthenticated,
        schema::AuthState::NotRequired => AgentAuthenticationState::NotRequired,
        _ => AgentAuthenticationState::Unknown,
    }
}

fn project_pool(pool: schema::QuotaPool) -> AgentQuotaPool {
    AgentQuotaPool {
        name: None,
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
                disabled: None,
            })
            .collect(),
    }
}

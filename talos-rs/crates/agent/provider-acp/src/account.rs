//! Read only the status fields advertised by this connection. Account identities,
//! provider-defined strings and diagnostic data stay out of the public response.

use agent_client_protocol::v2::schema;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentQuotaMeter, AgentQuotaPool,
    AgentQuotaPoolState,
};

use crate::connection::{Authentication, Handle};

/// Transient billing evidence for a single active ACP V2 account.
/// The kind and plan come from a matching adapter extension notification.
pub struct AcpAuthAccount<'a> {
    /// Empty when the adapter explicitly requires no sign-in.
    pub label: &'a str,
    /// The extension identifies a different route from the standard account.
    pub different_label: bool,
    pub kind: Option<&'a str>,
    pub plan: Option<&'a str>,
}

pub(crate) async fn status(
    handle: &Handle,
    inspector: &dyn crate::AcpProviderInspector,
    refresh: bool,
) -> AgentResult<AgentAccountStatus> {
    if !handle.capabilities().account_status {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "This ACP Agent does not support account status",
        ));
    }
    // Codex may publish its initial credential while quota/status is in flight.
    // Read the active account last so the first refresh sees that update.
    let quota = handle.quota().await;
    let auth = handle.authentication().await?;
    // A failed quota read cannot override an explicit sign-out.
    if auth
        .as_ref()
        .is_some_and(|a| a.state == schema::AuthState::Unauthenticated)
    {
        return Ok(AgentAccountStatus {
            authentication: Some(AgentAuthenticationState::Unauthenticated),
            billing_mode: None,
            quota: None,
        });
    }
    // An unavailable quota must not hide a successful authentication read.
    let mut quota = match quota {
        Ok(quota) => quota,
        Err(error) if !refresh && auth.is_some() => {
            talos_logging::report_error(&error);
            None
        }
        Err(error) => return Err(error),
    };
    let billing_mode = auth.as_ref().and_then(|auth| {
        let credential = auth.credential.as_ref();
        let label = match active_account(auth) {
            Some(account) => account.label.as_str(),
            None if auth.state == schema::AuthState::NotRequired && auth.accounts.is_empty() => "",
            None => return None,
        };
        let different_label = credential
            .and_then(|c| c.label.as_deref())
            .is_some_and(|l| l != label);
        let mode = inspector.billing_mode(AcpAuthAccount {
            label,
            different_label,
            kind: credential.map(|c| c.kind.as_str()),
            plan: credential.and_then(|c| c.plan()),
        });
        // An API route may authenticate through an upstream subscription.
        // Its meters describe the upstream account, not the selected route.
        if different_label && mode == Some(talos_types::AgentBillingMode::ApiKey) {
            quota = None;
        }
        mode
    });
    Ok(AgentAccountStatus {
        authentication: auth.map(|response| project_authentication(response.state)),
        billing_mode,
        quota: quota.map(|pools| pools.into_iter().map(project_pool).collect()),
    })
}

fn active_account(auth: &Authentication) -> Option<&schema::AuthAccount> {
    if auth.state != schema::AuthState::Authenticated {
        return None;
    }
    let mut active = auth.accounts.iter().filter(|a| a.active == Some(true));
    let account = active.next()?;
    active.next().is_none().then_some(account)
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

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;

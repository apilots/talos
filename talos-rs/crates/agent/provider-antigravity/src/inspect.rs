//! Antigravity CLI fallback inspector for `agy usage --json`.
//!
//! Invokes only the official `agy` CLI read-only subcommand when ACP does not
//! advertise quota metadata. Model thought discovery uses the shared ACP probe.
//! Never reads credential files or emits account identifiers.

use std::time::Duration;

use serde::Deserialize;
use talos_agent::AgentResult;
use talos_agent_provider_acp::{AcpInspectContext, AcpProviderInspector, InspectFuture};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentBillingMode, AgentQuotaMeter,
    AgentQuotaPool, AgentQuotaPoolState,
};

const USAGE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct AntigravityInspector;

impl AcpProviderInspector for AntigravityInspector {
    fn probe_session_timeout(&self) -> Duration {
        Duration::from_secs(10)
    }

    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move {
            let acp = ctx.acp_account_status().await?;
            if let Some(status) = &acp {
                if status.quota.is_some()
                    || status.authentication == Some(AgentAuthenticationState::Unauthenticated)
                {
                    return Ok(acp);
                }
            }
            let cli = ctx
                .cli_output(ctx.command, &["usage", "--json"], USAGE_TIMEOUT)
                .await
                .and_then(|output| {
                    parse_usage_json(&output).ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::ProviderUnavailable,
                            "Could not read the Antigravity usage response.",
                        )
                    })
                });
            match cli {
                Ok(status) => Ok(merge_account_status(acp, Some(status))),
                Err(error) if !ctx.refresh && acp.is_some() => {
                    talos_logging::report_error(&error);
                    Ok(acp)
                }
                Err(error) => Err(error),
            }
        })
    }
}

#[derive(Deserialize)]
struct AgyUsageEnvelope {
    status: Option<String>,
    command: Option<AgyUsageCommand>,
}

#[derive(Deserialize)]
struct AgyUsageCommand {
    data: Option<AgyUsageData>,
}

#[derive(Deserialize)]
struct AgyUsageData {
    #[serde(default)]
    groups: Vec<AgyUsageGroup>,
}

#[derive(Deserialize)]
struct AgyUsageGroup {
    name: Option<String>,
    #[serde(default)]
    buckets: Vec<AgyUsageBucket>,
}

#[derive(Deserialize)]
struct AgyUsageBucket {
    name: Option<String>,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
    #[serde(default)]
    disabled: bool,
}

pub(crate) fn merge_account_status(
    acp: Option<AgentAccountStatus>,
    cli: Option<AgentAccountStatus>,
) -> Option<AgentAccountStatus> {
    match (acp, cli) {
        (Some(mut base), Some(fallback)) => {
            if base.quota.is_none() {
                base.quota = fallback.quota;
            }
            if base.billing_mode.is_none() {
                base.billing_mode = fallback.billing_mode;
            }
            if base.authentication.is_none() {
                base.authentication = fallback.authentication;
            }
            Some(base)
        }
        (Some(base), None) => Some(base),
        (None, Some(fallback)) => Some(fallback),
        (None, None) => None,
    }
}

pub(crate) fn parse_usage_json(raw: &str) -> Option<AgentAccountStatus> {
    let start = raw.find('{')?;
    let envelope: AgyUsageEnvelope = serde_json::from_str(&raw[start..]).ok()?;
    let groups = envelope.command?.data?.groups;
    let authenticated = envelope
        .status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("SUCCESS"));
    let pools: Vec<AgentQuotaPool> = groups
        .into_iter()
        .map(|group| {
            let mut exhausted = false;
            let meters: Vec<AgentQuotaMeter> = group
                .buckets
                .into_iter()
                .map(|bucket| {
                    let frac = bucket.remaining_fraction.map(|v| v.clamp(0.0, 1.0));
                    if !bucket.disabled && frac.is_some_and(|v| v <= 0.0) {
                        exhausted = true;
                    }
                    let remaining = frac.map(|v| v * 100.0);
                    let used = frac.map(|v| (1.0 - v) * 100.0);
                    AgentQuotaMeter {
                        window: bucket.window.or(bucket.name),
                        resets_at: bucket.reset_time,
                        used,
                        limit: frac.map(|_| 100.0),
                        remaining,
                        unit: frac.map(|_| "percent".to_owned()),
                        used_percent: used,
                        disabled: if bucket.disabled { Some(true) } else { None },
                    }
                })
                .collect();
            AgentQuotaPool {
                name: group.name,
                state: Some(if exhausted {
                    AgentQuotaPoolState::Exhausted
                } else {
                    AgentQuotaPoolState::Available
                }),
                meters,
            }
        })
        .collect();
    let billing_mode = if pools.is_empty() {
        None
    } else {
        Some(AgentBillingMode::Subscription)
    };
    Some(AgentAccountStatus {
        authentication: Some(if authenticated {
            AgentAuthenticationState::Authenticated
        } else {
            AgentAuthenticationState::Unknown
        }),
        billing_mode,
        quota: Some(pools),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_more_time_only_for_opening_the_probe_session() {
        assert_eq!(
            AntigravityInspector.probe_session_timeout(),
            Duration::from_secs(10)
        );
        assert_eq!(
            talos_agent_provider_acp::DefaultAcpInspector.probe_session_timeout(),
            Duration::from_secs(4)
        );
    }

    #[test]
    fn parses_agy_usage_json_with_disabled_bucket() {
        let sample = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.06,"reset_time":"2026-12-21T15:02:14Z"},
                {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.97,"reset_time":"2026-12-19T13:53:07Z"}
            ]},
            {"name":"Claude and GPT models","buckets":[
                {"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0,"reset_time":"2026-12-21T17:40:55Z"},
                {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","disabled":true,"remaining_fraction":0.57}
            ]}
        ]}}}"#;
        let status = parse_usage_json(sample).expect("parsed status");
        assert_eq!(
            status.authentication,
            Some(AgentAuthenticationState::Authenticated)
        );
        assert_eq!(status.billing_mode, Some(AgentBillingMode::Subscription));
        let pools = status.quota.expect("quota pools");
        assert_eq!(pools.len(), 2);
        assert_eq!(pools[0].name.as_deref(), Some("Gemini Models"));
        assert_eq!(pools[0].state, Some(AgentQuotaPoolState::Available));
        assert_eq!(pools[0].meters.len(), 2);
        assert_eq!(pools[1].name.as_deref(), Some("Claude and GPT models"));
        assert_eq!(pools[1].state, Some(AgentQuotaPoolState::Exhausted));
        assert_eq!(pools[1].meters[1].disabled, Some(true));
    }

    #[test]
    fn merges_auth_only_acp_status_with_cli_quota_and_retains_auth_on_cli_failure() {
        let acp = AgentAccountStatus {
            authentication: Some(AgentAuthenticationState::Authenticated),
            billing_mode: None,
            quota: None,
        };
        let cli = AgentAccountStatus {
            authentication: Some(AgentAuthenticationState::Unknown),
            billing_mode: Some(AgentBillingMode::Subscription),
            quota: Some(vec![AgentQuotaPool {
                name: Some("Gemini Models".into()),
                state: Some(AgentQuotaPoolState::Available),
                meters: Vec::new(),
            }]),
        };
        let merged = merge_account_status(Some(acp.clone()), Some(cli)).expect("merged");
        assert_eq!(
            merged.authentication,
            Some(AgentAuthenticationState::Authenticated)
        );
        assert_eq!(merged.billing_mode, Some(AgentBillingMode::Subscription));
        assert_eq!(merged.quota.as_ref().map(Vec::len), Some(1));

        let retained = merge_account_status(Some(acp), None).expect("retained");
        assert_eq!(
            retained.authentication,
            Some(AgentAuthenticationState::Authenticated)
        );
        assert!(retained.quota.is_none());
    }
}

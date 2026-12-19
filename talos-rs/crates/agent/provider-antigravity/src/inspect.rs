//! Antigravity CLI fallback inspector for `agy usage --json` and `agy models`.
//!
//! Invokes only the official `agy` CLI read-only subcommands when ACP does not
//! advertise account/quota or per-model `thought_level` metadata. Never reads
//! credential files or emits account identifiers.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::Deserialize;
use talos_agent::AgentResult;
use talos_agent_provider_acp::{
    AcpInspectContext, AcpProviderInspector, InspectFuture, ModelThoughtCapability,
};
use talos_config::ReasoningEffort;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentBillingMode, AgentQuotaMeter,
    AgentQuotaPool, AgentQuotaPoolState, ReasoningReset,
};
use tokio::process::Command;

const USAGE_TIMEOUT: Duration = Duration::from_secs(10);
const MODELS_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) struct AntigravityInspector;

impl AcpProviderInspector for AntigravityInspector {
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move {
            let acp = ctx.acp_account_status().await?;
            if let Some(status) = &acp {
                if status.quota.is_some() {
                    return Ok(acp);
                }
            }
            let cli = run_cli(ctx, &["usage", "--json"], USAGE_TIMEOUT)
                .await
                .ok()
                .and_then(|output| parse_usage_json(&output));
            Ok(merge_account_status(acp, cli))
        })
    }

    fn discover_model_thoughts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<BTreeMap<String, ModelThoughtCapability>>> {
        Box::pin(async move {
            let mut map = match run_cli(ctx, &["models"], MODELS_TIMEOUT).await {
                Ok(output) => parse_models_output(&output),
                Err(_) => BTreeMap::new(),
            };
            if ctx.refresh {
                if let Ok(probed) = ctx.probe_model_thoughts().await {
                    for (key, cap) in probed {
                        if !cap.efforts.is_empty() || !map.contains_key(&key) {
                            map.insert(key, cap);
                        }
                    }
                }
            }
            Ok(map)
        })
    }
}

async fn run_cli(
    ctx: &AcpInspectContext<'_>,
    subcommand: &[&str],
    timeout: Duration,
) -> AgentResult<String> {
    let mut cmd = Command::new(ctx.command);
    cmd.args(subcommand)
        .current_dir(ctx.workspace_root)
        .envs(ctx.env)
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Antigravity CLI inspection timed out",
            )
        })?
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::ProviderUnavailable,
                "Failed to execute Antigravity CLI",
                error,
            )
        })?;
    if !output.status.success() {
        return Err(TalosError::new(
            ErrorCode::ProviderUnavailable,
            "Antigravity CLI inspection returned non-zero status",
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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

fn effort_rank(effort: ReasoningEffort) -> u8 {
    match effort {
        ReasoningEffort::Light => 0,
        ReasoningEffort::Medium => 1,
        ReasoningEffort::High => 2,
        ReasoningEffort::XHigh => 3,
        ReasoningEffort::Max => 4,
    }
}

fn split_effort_id(id: &str) -> Option<(&str, ReasoningEffort)> {
    const SUFFIXES: [(&str, ReasoningEffort); 7] = [
        ("-xhigh", ReasoningEffort::XHigh),
        ("-extra_high", ReasoningEffort::XHigh),
        ("-high", ReasoningEffort::High),
        ("-medium", ReasoningEffort::Medium),
        ("-low", ReasoningEffort::Light),
        ("-light", ReasoningEffort::Light),
        ("-max", ReasoningEffort::Max),
    ];
    for (suffix, effort) in SUFFIXES {
        if let Some(base) = id.strip_suffix(suffix) {
            if !base.is_empty() {
                return Some((base, effort));
            }
        }
    }
    None
}

fn strip_effort_name(name: &str) -> &str {
    const TAGS: [&str; 6] = [
        " (Low)",
        " (Light)",
        " (Medium)",
        " (High)",
        " (XHigh)",
        " (Max)",
    ];
    for tag in TAGS {
        if let Some(base) = name.strip_suffix(tag) {
            return base.trim();
        }
    }
    name.trim()
}

pub(crate) fn parse_models_output(raw: &str) -> BTreeMap<String, ModelThoughtCapability> {
    let mut by_key: BTreeMap<String, BTreeSet<u8>> = BTreeMap::new();
    let mut lookup: BTreeMap<u8, ReasoningEffort> = BTreeMap::new();
    for line in raw.lines() {
        let Some((id, name)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        let name = name.trim();
        if id.is_empty() {
            continue;
        }
        if let Some((base_id, effort)) = split_effort_id(id) {
            let rank = effort_rank(effort);
            lookup.insert(rank, effort);
            by_key.entry(base_id.to_owned()).or_default().insert(rank);
            let base_name = strip_effort_name(name);
            if !base_name.is_empty() {
                by_key.entry(base_name.to_owned()).or_default().insert(rank);
            }
        } else {
            by_key.entry(id.to_owned()).or_default();
            if !name.is_empty() {
                by_key.entry(name.to_owned()).or_default();
            }
        }
    }
    by_key
        .into_iter()
        .map(|(key, ranks)| {
            let efforts: Vec<ReasoningEffort> = ranks
                .into_iter()
                .filter_map(|rank| lookup.get(&rank).copied())
                .collect();
            (
                key,
                ModelThoughtCapability {
                    efforts,
                    current: None,
                    reset: Some(ReasoningReset::Inherit),
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn parses_agy_models_efforts_per_model() {
        let sample = "\
Fetching available models...
gemini-4-neon-high\tGemini Neon (High)
gemini-4-neon-xhigh\tGemini Neon (XHigh)
gemini-4-neon-medium\tGemini Neon (Medium)
gemini-4-neon-low\tGemini Neon (Low)
gemini-4-carbon-medium\tGemini Carbon (Medium)
gemini-4-carbon-high\tGemini Carbon (High)
gemini-4-carbon-low\tGemini Carbon (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
";
        let map = parse_models_output(sample);
        assert_eq!(
            map["Gemini Neon"].efforts,
            vec![
                ReasoningEffort::Light,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
            ]
        );
        assert_eq!(
            map["Gemini Carbon"].efforts,
            vec![
                ReasoningEffort::Light,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ]
        );
        assert!(map["Orchestrator (Neon)"].efforts.is_empty());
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

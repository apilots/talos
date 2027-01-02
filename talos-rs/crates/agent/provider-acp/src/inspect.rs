//! Per-Provider inspection abstraction for account status, quota, and model capabilities.
//!
//! Default methods use standard ACP V2/V1 queries. Concrete Providers may override
//! individual methods to invoke only their official CLI read-only subcommands when
//! ACP does not expose the data, without reading private credential files.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::{Duration, Instant};

use agent_client_protocol::v2::schema as v2;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentAccountStatus, AgentConfigOption, AgentProviderAccount};

use crate::configuration::ObservedThought;
use crate::connection::{Handle, NativeSession, Session};

const PER_MODEL_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const TOTAL_PROBE_BUDGET: Duration = Duration::from_secs(25);

pub type InspectFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

// Only report failures recovered here. Propagated errors belong to the RPC owner.
// Raw CLI output and ACP error bodies can contain credentials or account identities.
#[track_caller]
pub(crate) fn report_failure(provider: &str, code: ErrorCode, detail: impl std::fmt::Display) {
    talos_logging::report_error(
        &TalosError::new(code, "Agent provider inspection failed")
            .context(format!("ACP provider={provider} {detail}")),
    );
}

struct ProbeSessionGuard(Option<NativeSession>);

impl ProbeSessionGuard {
    fn session(&self) -> &Session {
        &self.0.as_ref().expect("active probe session").session
    }

    async fn close(mut self, provider: &str) {
        if let Some(native) = self.0.take() {
            match tokio::time::timeout(Duration::from_secs(2), native.session.close()).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => report_failure(
                    provider,
                    ErrorCode::ProviderUnavailable,
                    format_args!("probe_close rpc_code={:?}", error.code),
                ),
                Err(_) => {
                    report_failure(provider, ErrorCode::Timeout, "probe_close timeout_ms=2000")
                }
            }
        }
    }
}

impl Drop for ProbeSessionGuard {
    fn drop(&mut self) {
        if let Some(native) = self.0.take() {
            native.session.close_detached();
        }
    }
}

fn verified_thought(
    projected: &[AgentConfigOption],
    expected_model_id: &str,
) -> Option<ObservedThought> {
    if crate::configuration::active_model_id(projected) != Some(expected_model_id) {
        return None;
    }
    Some(crate::configuration::extract_thought(projected))
}

/// Read-only context supplied to [`AcpProviderInspector`] implementations.
pub struct AcpInspectContext<'a> {
    pub provider_id: &'a str,
    pub command: &'a Path,
    pub args: &'a [String],
    pub env: &'a BTreeMap<String, String>,
    pub workspace_root: &'a Path,
    pub options: &'a [AgentConfigOption],
    pub refresh: bool,
    inspector: &'a dyn AcpProviderInspector,
    handle: Option<&'a Handle>,
}

impl<'a> AcpInspectContext<'a> {
    pub(crate) fn new(
        provider: &'a crate::ProviderInner,
        workspace_root: &'a Path,
        options: &'a [AgentConfigOption],
        refresh: bool,
        handle: Option<&'a Handle>,
        inspector: &'a dyn AcpProviderInspector,
    ) -> Self {
        Self {
            provider_id: &provider.provider_id,
            command: provider.command.as_path(),
            args: &provider.args,
            env: &provider.env,
            workspace_root,
            options,
            refresh,
            handle,
            inspector,
        }
    }

    /// Run a read-only provider CLI probe. Never log arguments, output or account data.
    pub async fn cli_output(
        &self,
        executable: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> AgentResult<String> {
        let (status, stdout) = self
            .cli_output_with_status(executable, args, timeout)
            .await?;
        if !status.success() {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                format!("The {} account check failed ({status}).", self.provider_id),
            ));
        }
        Ok(stdout)
    }

    /// For commands whose documented exit codes distinguish account states.
    pub async fn cli_output_with_status(
        &self,
        executable: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> AgentResult<(std::process::ExitStatus, String)> {
        let provider = self.provider_id;
        let mut cmd = tokio::process::Command::new(executable);
        cmd.args(args)
            .current_dir(self.workspace_root)
            .envs(self.env)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        for key in talos_types::harness_gateway::HarnessGateway::RESERVED {
            cmd.env_remove(key);
        }
        let output = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| {
                TalosError::new(
                    ErrorCode::Timeout,
                    format!("The {provider} account check timed out."),
                )
            })?
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::ProviderUnavailable,
                    format!("Could not run the {provider} account check."),
                    error,
                )
            })?;
        Ok((
            output.status,
            String::from_utf8_lossy(&output.stdout).into_owned(),
        ))
    }

    pub fn supports_acp_account_status(&self) -> bool {
        self.handle
            .is_some_and(|handle| handle.capabilities().account_status)
    }

    /// Query the standard ACP V2/V1 `auth/status` and `quota/status` endpoints.
    /// Returns `Ok(None)` when the adapter does not advertise `account_status`.
    pub async fn acp_account_status(&self) -> AgentResult<Option<AgentAccountStatus>> {
        let Some(handle) = self
            .handle
            .filter(|handle| handle.capabilities().account_status)
        else {
            return Ok(None);
        };
        crate::account::status(handle, self.inspector, self.refresh)
            .await
            .map(Some)
    }

    /// Probe per-model `thought_level` options by opening one short-lived ACP
    /// session, cycling `set_config_option` across candidate models, and closing it.
    pub async fn probe_model_thoughts(&self) -> AgentResult<BTreeMap<String, ObservedThought>> {
        let Some(handle) = self.handle.filter(|handle| handle.can_close_session()) else {
            return Ok(BTreeMap::new());
        };
        let Some(model_option) = self
            .options
            .iter()
            .find(|option| option.category.as_deref() == Some("model"))
        else {
            return Ok(BTreeMap::new());
        };
        let active_id = crate::configuration::active_model_id(self.options);
        let targets: Vec<&str> = model_option
            .choices
            .iter()
            .map(|c| c.value.as_str())
            .filter(|id| !id.is_empty() && active_id != Some(*id))
            .collect();
        if targets.is_empty() {
            return Ok(BTreeMap::new());
        }

        let deadline = Instant::now() + TOTAL_PROBE_BUDGET;
        let provider = self.provider_id;
        let native = tokio::time::timeout(
            self.inspector
                .probe_session_timeout()
                .min(TOTAL_PROBE_BUDGET),
            handle.create(self.workspace_root, Default::default(), None),
        )
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::Timeout,
                "The model inspection session timed out.",
            )
        })?
        .map_err(|error| {
            TalosError::new(
                error.error_code(),
                "Could not open a model inspection session.",
            )
        })?;
        let guard = ProbeSessionGuard(Some(native));
        let session = guard.session();
        let session_id = session.session_id().clone();
        let mut results = BTreeMap::new();
        // Each diagnostic captures a stack. Aggregate partial failures once per probe.
        let (mut timed_out, mut failed, mut invalid, mut skipped) = (0, 0, 0, 0);
        for (index, model_id) in targets.iter().copied().enumerate() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                skipped = targets.len() - index;
                break;
            };
            let req = v2::SetSessionConfigOptionRequest::new(
                session_id.clone(),
                model_option.id.clone(),
                model_id,
            );
            let step = tokio::time::timeout(
                remaining.min(PER_MODEL_PROBE_TIMEOUT),
                session.set_config_option(req),
            )
            .await;
            match step {
                Err(_) => timed_out += 1,
                Ok(Err(_)) => failed += 1,
                Ok(Ok(options)) => match crate::configuration::project(&options)
                    .ok()
                    .and_then(|projected| verified_thought(&projected, model_id))
                {
                    Some(thought) => {
                        results.insert(model_id.to_owned(), thought);
                    }
                    None => invalid += 1,
                },
            }
        }
        guard.close(provider).await;
        if timed_out + failed + invalid + skipped > 0 {
            let code = if timed_out + skipped > 0 {
                ErrorCode::Timeout
            } else {
                ErrorCode::ProviderUnavailable
            };
            report_failure(provider, code, format_args!(
                "model_probe timed_out={timed_out} failed={failed} invalid={invalid} skipped={skipped}"
            ));
        }
        Ok(results)
    }
}

/// Provider-specific inspection hooks layered over generic ACP discovery.
pub trait AcpProviderInspector: Send + Sync + 'static {
    /// Classify the one active ACP V2 account without retaining identifying details.
    fn billing_mode(
        &self,
        _account: crate::AcpAuthAccount<'_>,
    ) -> Option<talos_types::AgentBillingMode> {
        None
    }

    /// Read authentication, billing mode, and subscription quota pools.
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move { ctx.acp_account_status().await })
    }

    /// Catalogs default to the same account as a live Session.
    fn catalog_accounts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Vec<AgentProviderAccount>>> {
        Box::pin(async move {
            Ok(self
                .account_status(ctx)
                .await?
                .into_iter()
                .map(|status| AgentProviderAccount {
                    label: None,
                    status,
                })
                .collect())
        })
    }

    /// Time allowed to open the temporary model inspection session.
    fn probe_session_timeout(&self) -> Duration {
        Duration::from_secs(4)
    }

    /// Discover per-model reasoning efforts for models not active in the initial ACP snapshot.
    /// Keys must match the raw ACP model ID returned by the adapter.
    fn discover_model_thoughts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<BTreeMap<String, ObservedThought>>> {
        Box::pin(async move {
            if ctx.refresh {
                ctx.probe_model_thoughts().await
            } else {
                Ok(BTreeMap::new())
            }
        })
    }
}

/// Default inspector relying solely on standard ACP capabilities.
pub struct DefaultAcpInspector;

impl AcpProviderInspector for DefaultAcpInspector {}

#[cfg(test)]
mod tests {
    use super::verified_thought;
    use talos_config::ReasoningEffort;
    use talos_types::{AgentConfigChoice, AgentConfigOption, AgentConfigValue};

    fn projected_options(active_model: &str, efforts: &[&str]) -> Vec<AgentConfigOption> {
        vec![
            AgentConfigOption {
                id: "model".into(),
                name: "Model".into(),
                description: None,
                category: Some("model".into()),
                current: AgentConfigValue::Id(active_model.into()),
                choices: vec![
                    AgentConfigChoice {
                        value: "model-a".into(),
                        name: "Model A".into(),
                        description: None,
                        group_id: None,
                        group: None,
                        permission_mode: None,
                    },
                    AgentConfigChoice {
                        value: "model-b".into(),
                        name: "Model B".into(),
                        description: None,
                        group_id: None,
                        group: None,
                        permission_mode: None,
                    },
                ],
            },
            AgentConfigOption {
                id: "thought_level".into(),
                name: "Thought".into(),
                description: None,
                category: Some("thought_level".into()),
                current: AgentConfigValue::Id(efforts.first().copied().unwrap_or("medium").into()),
                choices: efforts
                    .iter()
                    .map(|e| AgentConfigChoice {
                        value: (*e).into(),
                        name: (*e).into(),
                        description: None,
                        group_id: None,
                        group: None,
                        permission_mode: None,
                    })
                    .collect(),
            },
        ]
    }

    #[test]
    fn verified_thought_rejects_mismatched_active_model() {
        let projected = projected_options("model-a", &["low", "high"]);
        assert!(verified_thought(&projected, "model-b").is_none());
    }

    #[test]
    fn verified_thought_accepts_matching_active_model() {
        let projected = projected_options("model-b", &["low", "high"]);
        let thought = verified_thought(&projected, "model-b").expect("matching model thought");
        assert_eq!(
            thought.efforts,
            vec![ReasoningEffort::Light, ReasoningEffort::High]
        );
    }
}

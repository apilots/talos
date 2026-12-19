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

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v2::schema as v2;
use agent_client_protocol::Agent;
use talos_agent::AgentResult;
use talos_config::ReasoningEffort;
use talos_types::{AgentAccountStatus, AgentConfigOption, AgentConfigValue, ReasoningReset};

use crate::connection::{Handle, Peer};

const PER_MODEL_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const TOTAL_PROBE_BUDGET: Duration = Duration::from_secs(25);

pub type InspectFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Per-model reasoning capabilities observed from ACP or an official Provider CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelThoughtCapability {
    pub efforts: Vec<ReasoningEffort>,
    pub current: Option<ReasoningEffort>,
    pub reset: Option<ReasoningReset>,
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
    handle: &'a Handle,
}

impl<'a> AcpInspectContext<'a> {
    pub(crate) fn new(
        provider: &'a crate::ProviderInner,
        workspace_root: &'a Path,
        options: &'a [AgentConfigOption],
        refresh: bool,
        handle: &'a Handle,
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
        }
    }

    pub fn supports_acp_account_status(&self) -> bool {
        self.handle.capabilities().account_status
    }

    /// Query the standard ACP V2/V1 `auth/status` and `quota/status` endpoints.
    /// Returns `Ok(None)` when the adapter does not advertise `account_status`.
    pub async fn acp_account_status(&self) -> AgentResult<Option<AgentAccountStatus>> {
        if !self.supports_acp_account_status() {
            return Ok(None);
        }
        crate::account::status(self.handle).await.map(Some)
    }

    /// Probe per-model `thought_level` options by opening one short-lived ACP
    /// session, cycling `set_config_option` across candidate models, and closing it.
    pub async fn probe_model_thoughts(
        &self,
    ) -> AgentResult<BTreeMap<String, ModelThoughtCapability>> {
        let Some(model_option) = self
            .options
            .iter()
            .find(|option| option.category.as_deref() == Some("model"))
        else {
            return Ok(BTreeMap::new());
        };
        let active_id = match &model_option.current {
            AgentConfigValue::Id(id) => Some(id.as_str()),
            _ => None,
        };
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
        let mut results = BTreeMap::new();
        match &self.handle.peer {
            Peer::V1(peer) => {
                if !peer.can_close() {
                    return Ok(results);
                }
                let opened = tokio::time::timeout(
                    PER_MODEL_PROBE_TIMEOUT,
                    peer.connection
                        .send_request(v1::NewSessionRequest::new(self.workspace_root.to_owned()))
                        .block_task(),
                )
                .await;
                let Ok(Ok(session)) = opened else {
                    return Ok(results);
                };
                let session_id = session.session_id.0.clone();
                for model_id in targets {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    let req = v1::SetSessionConfigOptionRequest::new(
                        session_id.clone(),
                        model_option.id.clone(),
                        model_id,
                    );
                    let step = tokio::time::timeout(
                        remaining.min(PER_MODEL_PROBE_TIMEOUT),
                        peer.connection.send_request(req).block_task(),
                    )
                    .await;
                    if let Ok(Ok(resp)) = step {
                        if let Ok(v2_opts) = crate::v1::convert_options(resp.config_options) {
                            if let Ok(projected) = crate::configuration::project(&v2_opts) {
                                let thought = crate::configuration::extract_thought(&projected);
                                results.insert(model_id.to_owned(), thought.into());
                            }
                        }
                    }
                }
                if peer.can_close() {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), peer.close(&session_id)).await;
                }
            }
            Peer::V2(connection, _) => {
                let opened = tokio::time::timeout(
                    PER_MODEL_PROBE_TIMEOUT,
                    connection
                        .send_request_to(
                            Agent,
                            v2::NewSessionRequest::new(self.workspace_root.to_owned()),
                        )
                        .block_task(),
                )
                .await;
                let Ok(Ok(session)) = opened else {
                    return Ok(results);
                };
                let session_id = session.session_id.clone();
                for model_id in targets {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    let req = v2::SetSessionConfigOptionRequest::new(
                        session_id.clone(),
                        model_option.id.clone(),
                        model_id,
                    );
                    let step = tokio::time::timeout(
                        remaining.min(PER_MODEL_PROBE_TIMEOUT),
                        connection.send_request_to(Agent, req).block_task(),
                    )
                    .await;
                    if let Ok(Ok(resp)) = step {
                        if let Ok(projected) = crate::configuration::project(&resp.config_options) {
                            let thought = crate::configuration::extract_thought(&projected);
                            results.insert(model_id.to_owned(), thought.into());
                        }
                    }
                }
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    connection
                        .send_request_to(Agent, v2::CloseSessionRequest::new(session_id))
                        .block_task(),
                )
                .await;
            }
        }
        Ok(results)
    }
}

/// Provider-specific inspection hooks layered over generic ACP discovery.
pub trait AcpProviderInspector: Send + Sync + 'static {
    /// Read authentication, billing mode, and subscription quota pools.
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move { ctx.acp_account_status().await })
    }

    /// Discover per-model reasoning efforts for models not active in the initial ACP snapshot.
    /// Keys may match either the raw ACP model ID or the normalized model display name.
    fn discover_model_thoughts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<BTreeMap<String, ModelThoughtCapability>>> {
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

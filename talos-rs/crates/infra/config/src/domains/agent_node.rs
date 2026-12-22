use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};

/// Network configuration for a standalone Agent node.
/// This section is optional for local/embedded-only deployments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentNodeConfig {
    pub runner: Option<AgentNodeRunnerConfig>,
}

/// Stable identity and TLS endpoints for a standalone Agent node.
///
/// The registration credential is read from a protected file, not from the
/// Workspace or the serialized configuration value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentNodeRunnerConfig {
    /// Omitted/null uses outbound WSS.
    #[serde(default)]
    pub transport: Option<AgentNodeTransport>,
    pub node_id: String,
    pub control_plane_endpoint: String,
    pub credential_file: PathBuf,
    /// Optional private CA for the control plane; omitted uses system roots.
    #[serde(default)]
    pub trusted_ca_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AgentNodeTransport {
    /// Outbound authenticated WSS task/event stream to Talos Connections.
    Outbound,
}

impl AgentNodeRunnerConfig {
    pub fn transport(&self) -> AgentNodeTransport {
        self.transport.unwrap_or(AgentNodeTransport::Outbound)
    }
}

impl AgentNodeConfig {
    /// Reject node network surfaces without an HTTPS control endpoint and credential file.
    pub fn validate(&self) -> TalosResult<()> {
        if let Some(runner) = &self.runner {
            if runner.node_id.trim().is_empty()
                || runner.node_id == "embedded"
                || !runner.control_plane_endpoint.starts_with("https://")
                || runner.credential_file.as_os_str().is_empty()
                || runner
                    .trusted_ca_file
                    .as_ref()
                    .is_some_and(|path| path.as_os_str().is_empty())
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Agent node runner requires a node ID, HTTPS control endpoint, credential file",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "agent_node_tests.rs"]
mod tests;

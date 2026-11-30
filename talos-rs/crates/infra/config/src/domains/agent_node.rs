use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::network::GatewayConfig;

/// TLS listener serving node registration and authenticated management.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentNodeControlConfig {
    pub bind_address: String,
    pub tls_certificate_file: PathBuf,
    pub tls_private_key_file: PathBuf,
}

/// Stable identity and TLS endpoints for a standalone Agent node.
///
/// The registration credential is read from a protected file, not from the
/// Workspace or the serialized configuration value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentNodeRunnerConfig {
    /// Omitted/null uses outbound WSS unless managed-home Upgrade fills an
    /// explicit packaged YAML default (Docker: direct gRPC Connect).
    /// Explicit values win; listener settings and image markers never select it.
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
    /// Personal computers: outbound authenticated WSS task/event stream.
    Outbound,
    /// Authenticated gRPC bidirectional task/event stream to the Server.
    Direct,
}

impl AgentNodeRunnerConfig {
    pub fn transport(&self) -> AgentNodeTransport {
        self.transport.unwrap_or(AgentNodeTransport::Outbound)
    }
}

impl AgentNodeControlConfig {
    pub fn validate(&self, gateway: &GatewayConfig) -> TalosResult<()> {
        if !gateway.auth
            || self.bind_address.trim().is_empty()
            || self.tls_certificate_file.as_os_str().is_empty()
            || self.tls_private_key_file.as_os_str().is_empty()
        {
            return Err(TalosError::new(ErrorCode::InvalidRequest,
                "server.control_plane requires authenticated ingress, a bind address and TLS identity"));
        }
        Ok(())
    }
}

impl AgentNodeRunnerConfig {
    pub fn validate(&self) -> TalosResult<()> {
        if self.node_id.trim().is_empty()
            || self.node_id == "embedded"
            || !self.control_plane_endpoint.starts_with("https://")
            || self.credential_file.as_os_str().is_empty()
            || self
                .trusted_ca_file
                .as_ref()
                .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(TalosError::new(ErrorCode::InvalidRequest,
                "Worker registration requires a node ID, HTTPS control endpoint and credential file"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "agent_node_tests.rs"]
mod tests;

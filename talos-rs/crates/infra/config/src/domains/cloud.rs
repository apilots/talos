use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudConfig {
    pub computer_directory: ComputerDirectoryPolicy,
    pub relay: RelayClientPolicy,
    pub api_base_url: String,
    /// Product and Agent control-plane origin, independent of Cloud Auth.
    pub agent_base_url: String,
    /// Optional private CA for the Agent control plane; system roots are the default.
    pub agent_trusted_ca_file: Option<std::path::PathBuf>,
    pub web_base_url: String,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            computer_directory: ComputerDirectoryPolicy::default(),
            relay: RelayClientPolicy::default(),
            api_base_url: "http://127.0.0.1:8787".to_string(),
            agent_base_url: "https://agent.talos.love".to_string(),
            agent_trusted_ca_file: None,
            web_base_url: "http://127.0.0.1:3000".to_string(),
        }
    }
}

/// Personal-product directory freshness and request policy; no execution or Sync state.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComputerDirectoryPolicy {
    pub refresh_interval_seconds: u32,
    pub max_age_seconds: u32,
    pub rpc_timeout_seconds: u32,
    pub max_concurrent_requests: u16,
}
impl Default for ComputerDirectoryPolicy {
    fn default() -> Self {
        Self {
            refresh_interval_seconds: 5,
            max_age_seconds: 15,
            rpc_timeout_seconds: 5,
            max_concurrent_requests: 4,
        }
    }
}

/// Outbound personal-product relay timing. Protocol/frame/security limits are not tunable.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayClientPolicy {
    pub connect_timeout_seconds: u32,
    pub handshake_timeout_seconds: u32,
    pub heartbeat_interval_seconds: u32,
    pub heartbeat_timeout_seconds: u32,
    pub write_timeout_seconds: u32,
    pub reconnect_delay_seconds: u32,
}
impl Default for RelayClientPolicy {
    fn default() -> Self {
        Self {
            connect_timeout_seconds: 10,
            handshake_timeout_seconds: 10,
            heartbeat_interval_seconds: 15,
            heartbeat_timeout_seconds: 30,
            write_timeout_seconds: 30,
            reconnect_delay_seconds: 1,
        }
    }
}
impl RelayClientPolicy {
    pub(crate) fn validate(&self) -> talos_error::TalosResult<()> {
        if [
            self.connect_timeout_seconds,
            self.handshake_timeout_seconds,
            self.heartbeat_interval_seconds,
            self.heartbeat_timeout_seconds,
            self.write_timeout_seconds,
            self.reconnect_delay_seconds,
        ]
        .contains(&0)
            || self.heartbeat_timeout_seconds < self.heartbeat_interval_seconds
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "common.cloud.relay requires positive timings and heartbeat timeout >= interval.",
            ));
        }
        Ok(())
    }
}

/// Server relay timing; authorization and frame limits remain fixed protocol invariants.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RelayServerPolicy {
    pub handshake_timeout_seconds: u32,
    pub heartbeat_interval_seconds: u32,
    pub heartbeat_timeout_seconds: u32,
    pub write_timeout_seconds: u32,
    pub response_header_timeout_seconds: u32,
    pub lease_check_interval_seconds: u32,
}
impl Default for RelayServerPolicy {
    fn default() -> Self {
        Self {
            handshake_timeout_seconds: 10,
            heartbeat_interval_seconds: 15,
            heartbeat_timeout_seconds: 30,
            write_timeout_seconds: 30,
            response_header_timeout_seconds: 300,
            lease_check_interval_seconds: 1,
        }
    }
}
impl RelayServerPolicy {
    pub fn validate(&self) -> talos_error::TalosResult<()> {
        if [
            self.handshake_timeout_seconds,
            self.heartbeat_interval_seconds,
            self.heartbeat_timeout_seconds,
            self.write_timeout_seconds,
            self.response_header_timeout_seconds,
            self.lease_check_interval_seconds,
        ]
        .contains(&0)
            || self.heartbeat_timeout_seconds < self.heartbeat_interval_seconds
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "server.relay requires positive timings and heartbeat timeout >= interval.",
            ));
        }
        Ok(())
    }
}

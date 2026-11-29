use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudConfig {
    pub directory: ComputerDirectoryPolicy,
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
            directory: ComputerDirectoryPolicy::default(),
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

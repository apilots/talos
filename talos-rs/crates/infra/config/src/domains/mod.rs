pub mod agent;
pub mod agent_node;
pub mod automation;
pub mod cloud;
pub mod fs;
pub mod kernel;
pub mod managed_worker;
pub mod mcp_auth;
pub mod memory;
pub mod model_selection;
pub mod network;
pub mod plugins;
pub mod prompt;
pub mod skills;
pub mod storage;
pub mod sync;
pub mod tools;

pub mod custom_provider;

use crate::{
    AgentConfig, AgentNodeControlConfig, AgentNodeRunnerConfig, AutomationConfig, ChannelsConfig,
    CloudConfig, FsConfig, GatewayConfig, LlmConfig, MemoryConfig, MessageQueueConfig,
    ServerRuntimePolicy, StorageBackendConfig, WorkerRuntimeConfig, WorkspaceConfig,
};
use serde::{Deserialize, Serialize};

/// Host-wide settings shared by independently assembled product capabilities.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommonConfig {
    pub timezone: String,
    pub logging: talos_logging::LoggingConfig,
    pub cloud: CloudConfig,
}
impl Default for CommonConfig {
    fn default() -> Self {
        Self {
            timezone: crate::default_timezone(),
            logging: Default::default(),
            cloud: Default::default(),
        }
    }
}

/// Management capabilities shared by local Desktop/TUI and cloud products.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagementConfig {
    pub automation: AutomationConfig,
    pub channels: ChannelsConfig,
    pub storage: StorageBackendConfig,
    pub message_queue: MessageQueueConfig,
    pub timeline_replay_batch_size: usize,
    pub command_idempotency_ttl_hours: u32,
    pub background_task_drain_timeout_seconds: u32,
}
impl Default for ManagementConfig {
    fn default() -> Self {
        Self {
            automation: Default::default(),
            channels: Default::default(),
            storage: Default::default(),
            message_queue: Default::default(),
            timeline_replay_batch_size: 1024,
            command_idempotency_ttl_hours: 24,
            background_task_drain_timeout_seconds: 60,
        }
    }
}

/// Optional cloud control plane; managed Worker deployment is Server policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub gateway: GatewayConfig,
    pub control_plane: Option<AgentNodeControlConfig>,
    pub embedded_worker: bool,
    pub managed_workers: Option<WorkerRuntimeConfig>,
    pub runtime: ServerRuntimePolicy,
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            gateway: Default::default(),
            control_plane: None,
            embedded_worker: true,
            managed_workers: None,
            runtime: Default::default(),
        }
    }
}

/// Execution-host settings; model credentials and Harness state remain local.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerConfig {
    pub agent: AgentConfig,
    pub llm: LlmConfig,
    pub workspaces: WorkspaceConfig,
    pub memory: MemoryConfig,
    pub fs: FsConfig,
    pub registration: Option<AgentNodeRunnerConfig>,
    pub browser_bootstrap_interval_seconds: u32,
}
impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            agent: Default::default(),
            llm: Default::default(),
            workspaces: Default::default(),
            memory: Default::default(),
            fs: Default::default(),
            registration: None,
            browser_bootstrap_interval_seconds: 300,
        }
    }
}

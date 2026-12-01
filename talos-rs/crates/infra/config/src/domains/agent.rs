use std::num::{NonZeroU32, NonZeroUsize};

use serde::{Deserialize, Serialize};
use talos_error::TalosResult;

use crate::{AgentKernelConfig, ModelRef};

fn default_agent_id() -> String {
    "default".to_string()
}

fn default_agent_enabled() -> bool {
    true
}

fn default_max_messages_per_session() -> u32 {
    10
}

fn default_timeline_replay_batch_size() -> usize {
    1_024
}

fn default_command_idempotency_ttl_hours() -> u32 {
    24
}

/// Admission limits shared by all descendants of a primary Session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubagentAdmissionConfig {
    /// Maximum number of child segments below the primary Agent.
    pub max_depth: NonZeroUsize,
    /// Active child Turn count at which a new child can no longer start.
    pub max_active_turns: NonZeroU32,
}

impl Default for SubagentAdmissionConfig {
    fn default() -> Self {
        Self {
            max_depth: NonZeroUsize::new(3).unwrap(),
            max_active_turns: NonZeroU32::new(20).unwrap(),
        }
    }
}

/// Default handling of new composer input while a Session Turn is running.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    schemars::JsonSchema,
    ts_rs::TS,
)]
#[serde(rename_all = "lowercase")]
#[ts(rename_all = "lowercase")]
pub enum SessionMessageSendPolicy {
    #[default]
    Queue,
    Steer,
}

/// Session message queue settings and default send policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MessageQueueConfig {
    #[serde(default = "default_max_messages_per_session")]
    pub max_messages_per_session: u32,
    #[serde(default)]
    pub default_send_policy: SessionMessageSendPolicy,
}

impl Default for MessageQueueConfig {
    fn default() -> Self {
        Self {
            max_messages_per_session: default_max_messages_per_session(),
            default_send_policy: SessionMessageSendPolicy::Queue,
        }
    }
}

/// Typed Provider configuration for an Agent definition.
///
/// Add a variant only with a working AgentProvider implementation and
/// composition-root branch. Provider-private clients, handles, or
/// continuation references must not be stored here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentProviderConfig {
    Kernel {
        #[serde(default)]
        kernel: Box<AgentKernelConfig>,
    },
    Codex,
    Antigravity,
    Pi,
}

impl Default for AgentProviderConfig {
    fn default() -> Self {
        Self::Kernel {
            kernel: Box::default(),
        }
    }
}

/// Config-file representation of an Agent definition.
///
/// The config layer owns parsing and schema shape. The Harness layer converts
/// this into an AgentDefinition domain object before building a Provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDefinitionConfig {
    /// Stable Agent id used by Coordinator routing.
    #[serde(default = "default_agent_id")]
    pub id: String,

    /// Human-readable Agent name.
    #[serde(default = "default_agent_name")]
    pub name: String,

    /// Whether this definition should be instantiated.
    #[serde(default = "default_agent_enabled")]
    pub enabled: bool,

    /// Optional human-readable description.
    #[serde(default)]
    pub description: Option<String>,

    /// Optional typed Provider configuration; omitted uses the default Kernel Provider.
    #[serde(default)]
    pub provider: Option<AgentProviderConfig>,
}

/// Agent configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Agent name
    #[serde(default = "default_agent_name")]
    pub name: String,

    /// Persona file
    #[serde(default)]
    pub identity: Option<String>,

    /// Optional model used by Agent-owned auxiliary model calls.
    #[serde(default)]
    pub inner_model: Option<ModelRef>,

    /// Session-scoped in-memory message queue settings.
    #[serde(default)]
    pub message_queue: MessageQueueConfig,

    /// Admission policy for child Turns, independent of the Agent Provider.
    #[serde(default)]
    pub subagent_admission: SubagentAdmissionConfig,

    /// Maximum canonical events fetched for one replay page.
    #[serde(default = "default_timeline_replay_batch_size")]
    pub timeline_replay_batch_size: usize,

    /// Retention period for completed command idempotency facts.
    #[serde(default = "default_command_idempotency_ttl_hours")]
    pub command_idempotency_ttl_hours: u32,

    /// Default Kernel Provider settings.
    #[serde(default)]
    pub kernel: AgentKernelConfig,

    /// Optional multi-agent definitions. Empty means the default agent is synthesized.
    #[serde(default)]
    pub agents: Vec<AgentDefinitionConfig>,
}

fn default_agent_name() -> String {
    "talos".to_string()
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            name: default_agent_name(),
            identity: None,
            inner_model: None,
            message_queue: MessageQueueConfig::default(),
            subagent_admission: SubagentAdmissionConfig::default(),
            timeline_replay_batch_size: default_timeline_replay_batch_size(),
            command_idempotency_ttl_hours: default_command_idempotency_ttl_hours(),
            kernel: AgentKernelConfig::default(),
            agents: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlannerMode {
    #[default]
    BuiltIn,
}

impl PlannerMode {
    pub fn parse(value: &str) -> TalosResult<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "built_in" => Ok(Self::BuiltIn),
            other => Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("invalid planner mode: {}", other),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built_in",
        }
    }
}

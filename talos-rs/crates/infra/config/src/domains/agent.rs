use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use talos_error::{TalosError, TalosResult};

use crate::{AgentKernelConfig, ModelRef};

fn default_agent_id() -> String {
    "default".to_string()
}

fn default_agent_enabled() -> bool {
    true
}

fn is_empty_description(description: &Option<String>) -> bool {
    description.as_deref().is_none_or(str::is_empty)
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
    Codex {
        #[serde(default)]
        launch: ExternalAgentLaunchConfig,
    },
    Antigravity {
        #[serde(default)]
        launch: ExternalAgentLaunchConfig,
    },
    Claude {
        #[serde(default)]
        launch: ExternalAgentLaunchConfig,
    },
    Pi {
        #[serde(default)]
        launch: ExternalAgentLaunchConfig,
    },
}

/// Process settings for an external Agent; omitted commands use its launch profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalAgentLaunchConfig {
    pub command: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl Default for AgentProviderConfig {
    fn default() -> Self {
        Self::Kernel {
            kernel: Box::default(),
        }
    }
}

/// Durable root layout for an Agent's complete workspace.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentWorkspaceScope {
    /// Existing Agents use the complete user workspace root.
    #[default]
    User,
    /// Personal Agents use a dedicated immutable Agent-id child root.
    Agent,
}

/// Validate an immutable Agent id used as one collision-free path segment.
pub fn validate_agent_id(id: &str) -> TalosResult<()> {
    if id.is_empty()
        || id.len() > 128
        || !id.bytes().all(|value| {
            (value.is_ascii_lowercase() || value.is_ascii_digit()) || value == b'-' || value == b'_'
        })
    {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Agent id must contain 1-128 lowercase ASCII letters, digits, hyphens or underscores.",
        ));
    }
    Ok(())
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

    /// Whether new Sessions may select this definition.
    #[serde(default = "default_agent_enabled")]
    pub enabled: bool,

    /// Optional human-readable description.
    #[serde(default, skip_serializing_if = "is_empty_description")]
    pub description: Option<String>,

    /// Fixed personal conversation; absent for the ordinary system route.
    #[serde(default)]
    pub conversation_session_id: Option<String>,

    /// Read legacy configuration that carried an explicitly persisted revision.
    #[serde(default, skip_serializing)]
    pub revision: u64,

    /// Durable workspace layout; independent of display name and Provider kind.
    #[serde(default)]
    pub workspace_scope: AgentWorkspaceScope,

    /// Optional typed Provider configuration; omitted uses the default Kernel Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentProviderConfig>,
}

impl AgentDefinitionConfig {
    /// Stable optimistic concurrency token for this definition's content.
    /// The nonzero 53-bit range permits lossless transport to JavaScript clients.
    pub fn content_revision(&self) -> TalosResult<u64> {
        let mut content = serde_json::to_value(self).map_err(|error| {
            TalosError::internal_with_source("Encode Agent definition revision.", error)
        })?;
        content.sort_all_objects();
        let hash = Sha256::digest(content.to_string());
        let bytes = std::array::from_fn(|index| hash[index]);
        Ok(u64::from_be_bytes(bytes) % ((1 << 53) - 1) + 1)
    }
}

impl Default for AgentDefinitionConfig {
    fn default() -> Self {
        Self {
            id: default_agent_id(),
            name: default_agent_name(),
            enabled: true,
            description: None,
            conversation_session_id: None,
            revision: 0,
            workspace_scope: AgentWorkspaceScope::User,
            provider: None,
        }
    }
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

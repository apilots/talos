use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use talos_error::{TalosError, TalosResult};

use crate::{AgentKernelConfig, ModelRef, ReasoningEffort, ToolUserPermissionModeConfig};

fn is_empty_description(description: &Option<String>) -> bool {
    description.as_deref().is_none_or(str::is_empty)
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

/// Retention of safely resumable ACP subprocesses within one Provider instance.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AcpConfig {
    pub idle_timeout_secs: u64,
    pub max_idle_processes: usize,
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            idle_timeout_secs: 30 * 60,
            max_idle_processes: 3,
        }
    }
}

/// Session message queue settings and default send policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MessageQueueConfig {
    pub max_messages_per_session: u32,
    pub default_send_policy: SessionMessageSendPolicy,
}

impl Default for MessageQueueConfig {
    fn default() -> Self {
        Self {
            max_messages_per_session: 10,
            default_send_policy: SessionMessageSendPolicy::Queue,
        }
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ts_rs::TS,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum AgentProviderKind {
    Kernel,
    Codex,
    Antigravity,
    Pi,
    Claude,
}

impl AgentProviderKind {
    pub const ALL: [Self; 5] = [
        Self::Kernel,
        Self::Codex,
        Self::Antigravity,
        Self::Pi,
        Self::Claude,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Pi => "pi",
            Self::Claude => "claude",
        }
    }

    pub fn parse(value: &str) -> TalosResult<Self> {
        match value.trim() {
            "kernel" => Ok(Self::Kernel),
            "codex" => Ok(Self::Codex),
            "antigravity" => Ok(Self::Antigravity),
            "pi" => Ok(Self::Pi),
            "claude" => Ok(Self::Claude),
            other => Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("unsupported AgentProviderKind: {other}"),
            )),
        }
    }
}

impl std::fmt::Display for AgentProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for AgentProviderKind {
    type Err = TalosError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Per-Provider defaults for new Sessions.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AgentProviderDefaults {
    /// When absent, inherit both model and reasoning effort.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    /// With an explicit model, absence selects Off or the native default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<ToolUserPermissionModeConfig>,
}

impl AgentProviderDefaults {
    pub(crate) fn validate(&self) -> TalosResult<()> {
        if self
            .model
            .as_ref()
            .is_some_and(|model| model.provider.trim().is_empty() || model.id.trim().is_empty())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent Provider model requires a non-empty provider and id.",
            ));
        }
        if self.model.is_none() && self.reasoning_effort.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent Provider reasoning_effort requires a model.",
            ));
        }
        Ok(())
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
    /// Scoped Agents use a dedicated immutable Agent-id child root.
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
#[serde(default, deny_unknown_fields)]
pub struct AgentDefinitionConfig {
    /// Stable Agent id for dedicated Agent binding and Harness lookup.
    pub id: String,

    /// Human-readable Agent name.
    pub name: String,

    /// Whether new Sessions may select this definition.
    pub enabled: bool,

    /// Optional human-readable description.
    #[serde(skip_serializing_if = "is_empty_description")]
    pub description: Option<String>,

    /// Fixed personal conversation; absent for the ordinary system route.
    pub conversation_session_id: Option<String>,

    /// Durable workspace layout; independent of display name and Provider kind.
    pub workspace_scope: AgentWorkspaceScope,

    /// Optional typed Provider configuration; omitted uses the default Kernel Provider.
    #[serde(skip_serializing_if = "Option::is_none")]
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
            id: "default".to_string(),
            name: default_agent_name(),
            enabled: true,
            description: None,
            conversation_session_id: None,
            workspace_scope: AgentWorkspaceScope::User,
            provider: None,
        }
    }
}

/// Agent configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// Agent name
    pub name: String,

    /// Persona file
    pub identity: Option<String>,

    /// Optional model used by Agent-owned auxiliary model calls.
    pub inner_model: Option<ModelRef>,

    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<AgentProviderKind, AgentProviderDefaults>,

    pub acp: AcpConfig,

    /// Session-scoped in-memory message queue settings.
    pub message_queue: MessageQueueConfig,

    /// Admission policy for child Turns, independent of the Agent Provider.
    pub subagent_admission: SubagentAdmissionConfig,

    /// Maximum canonical events fetched for one replay page.
    pub timeline_replay_batch_size: usize,

    /// Default Kernel Provider settings.
    pub kernel: AgentKernelConfig,

    /// Optional multi-agent definitions. Empty means the default agent is synthesized.
    pub agents: Vec<AgentDefinitionConfig>,
}

fn default_agent_name() -> String {
    "talos".to_string()
}

impl AgentConfig {
    /// Use the host-wide Kernel override, falling back to the selected Kernel's own policy.
    pub fn default_kernel_permission_mode<'a>(
        &'a self,
        kernel: &'a AgentKernelConfig,
    ) -> &'a ToolUserPermissionModeConfig {
        self.providers
            .get(&AgentProviderKind::Kernel)
            .and_then(|defaults| defaults.permission_mode.as_ref())
            .unwrap_or(&kernel.tools.sandbox_policy.user_permission_mode)
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            name: default_agent_name(),
            identity: None,
            inner_model: None,
            providers: BTreeMap::new(),
            acp: AcpConfig::default(),
            message_queue: MessageQueueConfig::default(),
            subagent_admission: SubagentAdmissionConfig::default(),
            timeline_replay_batch_size: 1_024,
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

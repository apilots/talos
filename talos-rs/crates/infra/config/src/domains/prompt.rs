use serde::{Deserialize, Serialize};

/// Prompt defaults under agent.kernel
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapPromptWarningMode {
    Off,
    Once,
    Always,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentKernelBootstrapPromptConfig {
    /// Enable workspace bootstrap prompt injection.
    pub enabled: bool,

    /// Auto-create missing bootstrap files before reading them.
    pub auto_create_missing_files: bool,

    /// Maximum characters injected per bootstrap file.
    pub max_chars_per_file: usize,

    /// Whether truncation warnings should be surfaced in diagnostics.
    pub warning_mode: BootstrapPromptWarningMode,

    pub include_agents: bool,

    pub include_soul: bool,

    pub include_identity: bool,

    pub include_user: bool,

    pub include_heartbeat: bool,
}

impl Default for AgentKernelBootstrapPromptConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_create_missing_files: true,
            max_chars_per_file: 8_000,
            warning_mode: BootstrapPromptWarningMode::Once,
            include_agents: true,
            include_soul: true,
            include_identity: true,
            include_user: true,
            include_heartbeat: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReservedOutputPolicy {
    #[default]
    UseModelDefault,
    Fixed {
        tokens: usize,
    },
    Ratio {
        numerator: u32,
        denominator: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PromptWindowPolicy {
    pub reserved_output_tokens: ReservedOutputPolicy,

    pub compaction_buffer_tokens: usize,
}

impl Default for PromptWindowPolicy {
    fn default() -> Self {
        Self {
            reserved_output_tokens: ReservedOutputPolicy::default(),
            compaction_buffer_tokens: 4_096,
        }
    }
}

/// Prompt defaults under agent.kernel
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentKernelPromptConfig {
    /// Personal Agent display name captured by Kernel for each new Turn.
    #[serde(skip)]
    pub agent_name: Option<String>,

    /// Prompt context window governance policy.
    pub window: PromptWindowPolicy,

    /// Workspace bootstrap prompt policy.
    pub bootstrap: AgentKernelBootstrapPromptConfig,
}

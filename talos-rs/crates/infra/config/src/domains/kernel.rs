use serde::{Deserialize, Serialize};

use crate::{
    default_timezone, AgentKernelPromptConfig, PlannerMode, PluginsRuntimeConfig, RuntimeEnv,
    SkillsRuntimeConfig, ToolsRuntimeConfig,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AgentKernelCompactionConfig {
    pub model: Option<String>,

    pub trigger_ratio_percent: u8,

    pub hard_ratio_percent: u8,

    pub recent_messages_keep: usize,

    pub recent_messages_max_chars: usize,

    pub compacted_recent_messages_keep: usize,

    pub compacted_recent_messages_max_chars: usize,

    pub recent_summaries_keep: usize,

    pub summary_max_chars: usize,

    pub compacted_summary_max_chars: usize,

    pub source_recent_messages_limit: usize,

    pub source_recent_tool_results_limit: usize,

    pub tool_output_keep_last: usize,

    pub tool_output_max_chars: usize,

    pub compacted_tool_output_max_chars: usize,

    pub source_recent_tool_exchanges_limit: usize,

    pub tool_exchange_keep_last: usize,

    pub tool_exchange_max_chars: usize,

    pub compacted_tool_exchange_max_chars: usize,

    pub retrieved_memories_keep: usize,

    pub retrieved_memory_max_chars: usize,

    pub compacted_retrieved_memory_max_chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AgentKernelOutputConfig {
    pub max_tokens: u32,

    pub upper_limit: u32,
}

impl AgentKernelOutputConfig {
    pub fn effective_max_tokens(&self) -> u32 {
        self.max_tokens.min(self.upper_limit).max(1)
    }
}

impl Default for AgentKernelOutputConfig {
    fn default() -> Self {
        Self {
            max_tokens: 32_000,
            upper_limit: 64_000,
        }
    }
}

impl Default for AgentKernelCompactionConfig {
    fn default() -> Self {
        Self {
            model: None,
            trigger_ratio_percent: 85,
            hard_ratio_percent: 95,
            recent_messages_keep: 24,
            recent_messages_max_chars: 4_000,
            compacted_recent_messages_keep: 2,
            compacted_recent_messages_max_chars: 1_200,
            recent_summaries_keep: 2,
            summary_max_chars: 1_200,
            compacted_summary_max_chars: 800,
            source_recent_messages_limit: 48,
            source_recent_tool_results_limit: 12,
            tool_output_keep_last: 2,
            tool_output_max_chars: 2_000,
            compacted_tool_output_max_chars: 600,
            source_recent_tool_exchanges_limit: 12,
            tool_exchange_keep_last: 2,
            tool_exchange_max_chars: 600,
            compacted_tool_exchange_max_chars: 300,
            retrieved_memories_keep: 4,
            retrieved_memory_max_chars: 2_000,
            compacted_retrieved_memory_max_chars: 800,
        }
    }
}

/// Kernel Provider configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentKernelConfig {
    /// Runtime environment loaded by the Talos configuration layer.
    #[serde(skip)]
    pub runtime_env: RuntimeEnv,

    /// Runtime-only effective workspace root injected for one execution.
    #[serde(skip)]
    pub workspace_dir: String,

    /// Maximum parallel tool executions
    pub tool_parallelism: usize,

    /// Maximum bytes returned by each tool execution payload
    pub tool_result_max_bytes: usize,

    /// Trigger context compaction when session memory exceeds this threshold
    pub context_compaction_max_bytes: usize,

    /// Runtime timezone propagated from top-level config.
    pub timezone: String,

    /// Planner mode used by the general turn policy.
    pub planner_mode: PlannerMode,

    /// Prompt builder defaults
    pub prompt: AgentKernelPromptConfig,

    /// LLM response output token policy.
    pub output: AgentKernelOutputConfig,

    /// Context compaction policy and model override.
    pub compaction: AgentKernelCompactionConfig,

    /// Tools runtime defaults
    pub tools: ToolsRuntimeConfig,

    /// Skills runtime defaults
    pub skills: SkillsRuntimeConfig,

    /// Plugin manager runtime defaults
    pub plugins: PluginsRuntimeConfig,
}

impl Default for AgentKernelConfig {
    fn default() -> Self {
        Self {
            runtime_env: RuntimeEnv::default(),
            workspace_dir: String::new(),
            tool_parallelism: 3,
            tool_result_max_bytes: 64 * 1024,
            context_compaction_max_bytes: 256 * 1024,
            timezone: default_timezone(),
            planner_mode: PlannerMode::BuiltIn,
            prompt: AgentKernelPromptConfig::default(),
            output: AgentKernelOutputConfig::default(),
            compaction: AgentKernelCompactionConfig::default(),
            tools: ToolsRuntimeConfig::default(),
            skills: SkillsRuntimeConfig::default(),
            plugins: PluginsRuntimeConfig::default(),
        }
    }
}

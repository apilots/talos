mod automation_control;
mod swarm_control;
mod worktree_control;
pub use worktree_control::{CheckoutFuture, WorktreeControl, WorktreeUpdateStream};
mod image;
pub use automation_control::{AutomationControl, AutomationControlFuture};
pub use image::ToolImageStore;
pub use swarm_control::{
    SwarmControl, SwarmControlFuture, SwarmToolRole, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME,
    SWARM_TOOL_NAME,
};
pub mod command_risk;
pub mod context;
pub mod handlers;
pub mod invocation;
pub mod mcp;
pub mod orchestrator;
pub mod output;
pub mod output_budget;
pub mod registry;
pub mod router;
pub mod runtimes;
pub mod spec;
pub mod state;
pub mod subagent;
pub mod r#trait;
pub mod trait_impl;
mod worker_environment;
pub use worker_environment::WorkerToolEnvironment;

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod sandbox_e2e_tests;

pub use command_risk::{
    BashCommandFacts, CommandRiskAssessmentError, CommandRiskAssessmentInput, CommandRiskAssessor,
    EffectivePermissionSummary, LlmCommandRiskAssessor,
};
pub use context::{
    InvocationCancellation, ToolContext, ToolProgressEmitter, ToolProgressEvent, ToolProgressKind,
};
pub use handlers::{DynamicToolHandler, LocalToolHandler, McpToolHandler, ToolHandler};
pub use invocation::{ToolCallPayload, ToolDispatchContext, ToolInvocation};
pub use mcp::{mcp_tool_name, split_mcp_tool_name, McpConnectionManager};
pub use output::{
    NextTurnFailurePayload, TalosToolErrorKind, ToolDispatchFailure, ToolDispatchOutcome,
    ToolDispatchResult, ToolOutputPayload, ToolPending, ToolResultEnvelope, ToolResultError,
    ToolResultPendingMeta, ToolResultPolicyMeta, ToolResultStatus,
};
pub use r#trait::{decode_tool_input, decode_tool_request, Tool};
pub use registry::{ToolDefinitionProvider, ToolExecutorPort, ToolRegistry, ToolRuntime};
pub use router::ToolRouter;
pub use spec::{
    default_governance_for_source, RegisteredToolSpec, ToolCatalog, ToolParallelism,
    ToolPayloadKind, ToolSelection, ToolSelectionPhase, ToolSelectionRequest, ToolSource,
};
pub use state::{
    get_session_tool_state, CatalogToolEntry, ContentReplacementState, DeferredToolState,
    ReadFileStateEntry, ReadFileStateSource, ReadFileStateStore, SessionToolState, TaskStateEntry,
    TaskStateStore, ToolCatalogState, ToolResultBudgetState,
};
pub use subagent::{AgentControl, AgentControlFuture};
pub use talos_tools_sandbox::{AbsolutePathBuf, ToolSandboxEnvironment};

// Built-in tools
pub mod tools {
    macro_rules! tool_names {
        ($name:literal, internal = $internal:literal) => {
            fn name(&self) -> &str {
                $name
            }
            fn internal_name(&self) -> &str {
                $internal
            }
        };
        ($name:literal, alias = $alias:literal) => {
            tool_names!($name, internal = $alias);
            fn aliases(&self) -> &'static [&'static str] {
                &[$alias]
            }
        };
    }

    macro_rules! output_budget {
        ($bytes:expr, preview_lines = $lines:expr, persist = $persist:expr) => {
            fn result_policy(&self) -> $crate::spec::ToolResultPolicy {
                $crate::spec::ToolResultPolicy {
                    max_inline_bytes: $bytes,
                    preview_lines: $lines,
                    persist_large_output: $persist,
                }
            }
        };
    }

    pub mod ask_user_question;
    pub mod automation;
    pub mod bash;
    pub mod edit;
    pub mod glob;
    pub mod grep;
    pub mod memory_get;
    pub mod memory_search;
    pub mod read;
    pub(super) mod subagent;
    pub mod swarm;
    pub mod todo_write;
    pub mod tool_search;
    pub mod user_workspace_memory_update;
    pub mod web_fetch;
    pub mod web_search;
    pub mod worktree;
    pub mod write;
}

#[cfg(test)]
#[path = "tools/memory_tools_tests.rs"]
mod memory_tools_tests;

// Re-export the built-in tools
pub use tools::{
    ask_user_question::AskUserQuestionTool, automation::AutomationTool, bash::BashTool,
    edit::EditTool, glob::GlobTool, grep::GrepTool, memory_get::MemoryGetTool,
    memory_search::MemorySearchTool, read::ReadTool, swarm::BoardPostTool, swarm::BoardReadTool,
    swarm::SwarmTool, todo_write::TodoWriteTool, tool_search::ToolSearchTool,
    user_workspace_memory_update::UserWorkspaceMemoryUpdateTool, web_fetch::WebFetchTool,
    web_search::WebSearchTool, write::WriteTool,
};

use std::sync::Arc;

pub fn register_core_local_tools(registry: &ToolRegistry) {
    // File tools
    registry.register(Arc::new(ReadTool));
    registry.register(Arc::new(WriteTool));
    registry.register(Arc::new(EditTool));
    registry.register(Arc::new(GlobTool));
    registry.register(Arc::new(GrepTool));
    // Exec tools (runtime-based)
    registry.register(Arc::new(BashTool));
    // Memory tools
    registry.register(Arc::new(MemorySearchTool));
    registry.register(Arc::new(MemoryGetTool));
    registry.register(Arc::new(UserWorkspaceMemoryUpdateTool));
    // Catalog and workflow tools
    registry.register(Arc::new(ToolSearchTool));
    registry.register(Arc::new(TodoWriteTool));
    registry.register(Arc::new(AskUserQuestionTool));
    registry.register(Arc::new(AutomationTool));
    registry.register(Arc::new(tools::worktree::WorktreeTool));
}

pub fn register_network_tools(registry: &ToolRegistry) {
    registry.register(Arc::new(WebSearchTool));
    registry.register(Arc::new(WebFetchTool));
}

/// Registers the complete formal subagent Tool set as one release surface.
pub fn register_subagent_tools(registry: &ToolRegistry) {
    for tool in tools::subagent::subagent_tools() {
        registry.register(tool);
    }
}

/// Registers the Swarm collaboration Tool set (`swarm`, `board_post`, `board_read`).
pub fn register_swarm_tools(registry: &ToolRegistry) {
    for tool in tools::swarm::swarm_tools() {
        registry.register(tool);
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

pub use talos_types::ToolInputFile;

pub use talos_types::ToolOutputFile;

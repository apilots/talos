use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::AgentPath,
        talos_types::AgentTurnRef,
        talos_types::SubagentRef,
        talos_types::SubagentSpawnResult,
        talos_types::SendMessageResult,
        talos_types::SubagentOutcome,
        talos_types::SubagentUpdateKind,
        talos_types::SubagentUpdate,
        talos_types::SubagentSnapshot,
        talos_types::AgentTreeNode,
        talos_types::AgentTreeSnapshot,
        talos_types::SideChatAction,
        talos_types::SessionSideChatRequest,
        talos_types::SideChatInfo,
        talos_types::SessionSideChatResponse,
        talos_types::SessionSubagentsRequest,
        talos_types::SessionSubagentsResponse,
        talos_types::SessionSubagent,
        talos_types::SessionSubagentStatus,
        talos_types::CollaborationToolResult,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("subagents", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(
        declarations(),
        "AgentProviderKind, AgentUserInput, ModelSelection, UserPermissionMode",
    )
}

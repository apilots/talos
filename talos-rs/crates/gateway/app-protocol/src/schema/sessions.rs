//! Session lifecycle, history and delivery contracts.
use super::typescript;

fn declarations() -> Vec<(String, String)> {
    typescript::declarations!(
        talos_types::SessionListRequest,
        talos_types::SessionListEntry,
        talos_types::SessionListResponse,
        talos_types::SessionGetRequest,
        talos_types::SessionGetResponse,
        talos_types::SessionPatchRequest,
        talos_types::SessionUpdateResponse,
        talos_types::SessionDeleteRequest,
        talos_types::SessionDeleteResponse,
        talos_types::SessionCloseRequest,
        talos_types::SessionCloseResponse,
        talos_types::SessionCompactRequest,
        talos_types::SessionCompactResponse,
        talos_types::SessionClearRequest,
        talos_types::SessionClearResponse,
        talos_types::SessionForkRequest,
        talos_types::SessionRebuildViewRequest,
        talos_types::SessionRebuildViewResponse,
        talos_types::SessionInfo,
        talos_types::SessionUsage,
        talos_types::SessionActiveTurnRequest,
        talos_agent_api::SessionActiveTurnResponse,
        talos_agent_api::SessionActiveTurnStatus,
        talos_agent_api::SessionActiveTurnChangedNotification,
        talos_types::SessionSubagentsRequest,
        talos_types::SessionSubagentsResponse,
        talos_types::SessionSubagent,
        talos_types::SessionSubagentStatus,
        talos_types::SessionHistorySort,
        talos_types::SessionHistoryRequest,
        talos_agent_api::SessionHistoryResponse,
        talos_agent_api::SessionHistoryTurn,
        talos_types::talos::SessionSourceType,
        talos_types::talos::SessionSourceProvider,
        talos_types::SessionMessageSendPolicy,
        talos_types::SessionConf,
        talos_error::SessionOwnerKind,
        talos_types::SessionSendInput,
        talos_types::SessionSendRequest,
        talos_types::SessionDeliveryStatus,
        talos_types::SessionSendResponse,
        talos_types::SessionDeliveryTriggerSource,
        talos_types::SessionDeliveryAuthor,
        talos_types::SessionDeliveryInput,
    )
}

pub(super) fn imports() -> String {
    typescript::imports("sessions", declarations())
}

pub fn generate_typescript() -> String {
    typescript::generate(declarations(), "ActiveTurnSnapshot, AgentRef, AgentRunResult, AgentTurnRef, AutomationInputOrigin, ContextUsage, ModelSelection, OptionalCurrentDirectoryPatch, SubagentRef, TimelineActiveTurn, TimelineEvent, TokenUsage, UserPermissionMode")
}

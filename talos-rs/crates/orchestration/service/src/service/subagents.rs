use talos_store::session::SessionRecord;
use talos_types::{
    AgentTreeSnapshot, FollowUpSubagentRequest, InterruptSubagentRequest, ListSubagentsRequest,
    SendMessageResult, SendSubagentMessageRequest, SpawnSubagentRequest, SubagentSnapshot,
    SubagentSpawnResult, WaitSubagentRequest,
};

use super::{Actor, ServiceResult, TalosService};

impl TalosService {
    /// Persist an ordinary Agent-tree binding for a lease-authorized Worker.
    /// This intentionally does not start a Turn or implement any team policy.
    pub async fn stage_worker_child_binding(
        &self,
        parent: SessionRecord,
        turn: talos_types::AgentTurnRef,
        path: talos_types::AgentPath,
        parent_model: talos_types::ModelSelection,
        member_model: Option<talos_types::ModelSelection>,
    ) -> talos_error::TalosResult<SessionRecord> {
        self.turns.validate_subagent_depth(&path)?;
        self.sessions
            .stage_child_binding(parent, turn, path, parent_model, member_model)
            .await
    }

    pub async fn get_session_subagents(
        &self,
        actor: &Actor,
        request: talos_types::SessionSubagentsRequest,
    ) -> ServiceResult<talos_types::SessionSubagentsResponse> {
        let root = self.access.load_session(actor, &request.session_id).await?;
        self.subagents.session_page(&root, request).await
    }

    /// Starts one child Session owned by the caller's active parent turn.
    pub async fn spawn_subagent(
        &self,
        request: SpawnSubagentRequest,
    ) -> ServiceResult<SubagentSpawnResult> {
        self.subagents.spawn(request).await
    }

    /// Sends a message to one authorized running child Turn.
    pub async fn send_subagent_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> ServiceResult<SendMessageResult> {
        self.subagents.send_message(request).await
    }

    /// Waits until one selected child reaches a terminal state or the timeout expires.
    pub async fn wait_subagent(
        &self,
        request: WaitSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.wait(request).await
    }

    /// Requests cancellation of one authorized descendant Session.
    pub async fn interrupt_subagent(
        &self,
        request: InterruptSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.interrupt(request).await
    }

    /// Starts another turn in an idle authorized descendant Session.
    pub async fn follow_up_subagent(
        &self,
        request: FollowUpSubagentRequest,
    ) -> ServiceResult<SubagentSnapshot> {
        self.subagents.follow_up(request).await
    }

    /// Lists the complete Agent tree rooted at the caller's collaboration root.
    pub async fn list_subagents(
        &self,
        request: ListSubagentsRequest,
    ) -> ServiceResult<AgentTreeSnapshot> {
        self.subagents.list(request).await
    }
}

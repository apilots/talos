//! Forward Session checkout requests to the local execution runtime.
use super::SessionService;
use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    SessionWorktreeBinding, WorktreeCommand, WorktreeRequest, WorktreeResult, WorktreeUpdate,
};

impl SessionService {
    pub(crate) async fn reject_pending_switch(&self, id: &str) -> TalosResult<()> {
        if let Some(store) = &self.execution_store {
            if store.pending_switch(id).await?.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "A worktree switch is settling.",
                ));
            }
        }
        Ok(())
    }

    pub(crate) async fn worktree_updates(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
        input: Option<&talos_agent_api::AgentMessage>,
    ) -> TalosResult<agent_protocol::WorktreeUpdateStream> {
        if record.provider_kind != talos_types::AgentProviderKind::Kernel
            && crate::workspace::WorktreeService::is_directory_changing(&command)
            && self
                .worktrees
                .as_ref()
                .and_then(|worktrees| worktrees.directory_change_check())
                .is_none()
        {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Directory change validation is unavailable for this Agent Provider.",
            ));
        }
        let directory = self.resolve_unbound_directory(record).await?;
        let namespace = self.workspace_user_id(&record.binding()).await?;
        self.local_environment(talos_types::LOCAL_COMPUTER_ID, &record.user_id)
            .await?
            .worktree(
                Self::environment_context(&namespace, Some(record.workspace_id.clone())),
                WorktreeRequest {
                    session_id: match (&command, &record.tree_root_session_id) {
                        (WorktreeCommand::Read, Some(root)) => root.clone(),
                        _ => record.id.clone(),
                    },
                    operation_id,
                    turn_text: input
                        .map(agent_protocol::placement_text_blocks)
                        .unwrap_or_default(),
                    directory,
                    command,
                },
            )
            .await
    }

    pub(crate) async fn execution_worktree_binding(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        Ok(self
            .worktree_result(record, WorktreeCommand::Verify)
            .await?
            .binding)
    }

    pub(crate) async fn execution_worktree_snapshot(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<SessionWorktreeBinding>> {
        Ok(self
            .worktree_result(record, WorktreeCommand::Read)
            .await?
            .binding)
    }

    /// Only Turn placement projects intermediate notices onto the Timeline.
    pub(crate) async fn worktree_result(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
    ) -> TalosResult<WorktreeResult> {
        self.worktree_result_for_operation(record, command, uuid::Uuid::new_v4().to_string())
            .await
    }

    pub(crate) async fn worktree_result_for_operation(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<WorktreeResult> {
        let mut updates = self
            .worktree_updates(record, command, operation_id, None)
            .await?;
        while let Some(update) = updates.next().await {
            if let WorktreeUpdate::Completed(result) = update? {
                return Ok(result);
            }
        }
        Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Worktree operation ended without a result.",
        ))
    }
}

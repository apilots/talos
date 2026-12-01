//! Forward Session checkout requests to the owning Worker.
use super::SessionService;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::{WorktreeCommand, WorktreeRequest};

impl SessionService {
    pub(crate) async fn worktree_updates(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<agent_protocol::WorktreeUpdateStream> {
        let directory = self.resolve_unbound_directory(record).await?;
        self.worker_environment(&record.execution_node_id, &record.user_id)
            .await?
            .worktree(
                Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                WorktreeRequest {
                    session_id: record.id.clone(),
                    operation_id,
                    directory,
                    caller: None,
                    command,
                },
            )
            .await
    }

    pub(crate) async fn worker_worktree_binding(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        self.read_worktree_binding(record, WorktreeCommand::Verify)
            .await
    }

    pub(crate) async fn worker_worktree_snapshot(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        self.read_worktree_binding(record, WorktreeCommand::Read)
            .await
    }

    async fn read_worktree_binding(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
    ) -> TalosResult<Option<talos_types::SessionWorktreeBinding>> {
        use futures_util::StreamExt;
        let mut updates = self
            .worktree_updates(record, command, String::new())
            .await?;
        while let Some(update) = updates.next().await {
            if let talos_types::WorktreeUpdate::Completed(result) = update? {
                return Ok(result.binding);
            }
        }
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Worker checkout resolution ended without a result.",
        ))
    }
}

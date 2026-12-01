use super::SessionService;
use agent_protocol::WorkerWorktreeRequest;
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::{
    PatchSessionParams, SessionRecord, SessionRecordPatch, SessionTreeIdentity,
};
use talos_types::{GitPlacement, SessionWorktreeBinding};

impl SessionService {
    pub(super) async fn verify_worktree(
        &self,
        record: &SessionRecord,
        binding: SessionWorktreeBinding,
    ) -> TalosResult<SessionWorktreeBinding> {
        self.worktree_operation(record, WorkerWorktreeRequest::Verify(binding))
            .await
    }

    pub(crate) async fn ensure_git_placement_idle(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<()> {
        if !matches!(record.tree_identity, SessionTreeIdentity::Primary)
            || self.has_active_subagent_turn(&record.id).await?
        {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "The working directory can only be changed in the main Session after its agents finish.",
            ));
        }
        self.ensure_worker_idle(record).await.map(|_| ())
    }

    pub(crate) async fn apply_git_placement(
        &self,
        record: &SessionRecord,
        placement: GitPlacement,
        operation_id: uuid::Uuid,
    ) -> TalosResult<(SessionRecord, PathBuf)> {
        self.ensure_git_placement_idle(record).await?;
        let directory = self
            .resolve_working_directory(record)
            .await?
            .ok_or_else(missing_checkout)?;
        let bind_checkout = matches!(
            placement,
            GitPlacement::CreateWorktree { .. } | GitPlacement::BindWorktree { .. }
        );
        let binding = self
            .worktree_operation(
                record,
                WorkerWorktreeRequest::Place {
                    directory: directory.clone(),
                    expected_common_directory: record
                        .worktree_binding
                        .as_ref()
                        .map(|binding| binding.git_common_directory.clone()),
                    operation_id,
                    placement,
                },
            )
            .await?;
        if !bind_checkout {
            return Ok((record.clone(), directory));
        }
        self.persist_worktree(record, binding).await
    }

    async fn persist_worktree(
        &self,
        record: &SessionRecord,
        binding: SessionWorktreeBinding,
    ) -> TalosResult<(SessionRecord, PathBuf)> {
        if record
            .worktree_binding
            .as_ref()
            .is_some_and(|previous| previous.git_common_directory != binding.git_common_directory)
        {
            return Err(TalosError::authorization_denied());
        }
        let checkout_root = binding.checkout_root.clone();
        let updated = self
            .session_store
            .patch_session(PatchSessionParams {
                session_id: record.id.clone(),
                change: SessionRecordPatch::Worktree(binding),
                last_activity: chrono::Utc::now()
                    .timestamp_millis()
                    .try_into()
                    .unwrap_or_default(),
            })
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "The Session no longer exists.")
            })?;
        Ok((updated, checkout_root))
    }

    async fn worktree_operation(
        &self,
        record: &SessionRecord,
        request: WorkerWorktreeRequest,
    ) -> TalosResult<SessionWorktreeBinding> {
        self.worker_environment(&record.execution_node_id, &record.user_id)
            .await?
            .session_worktree(
                Self::environment_context(&record.user_id, Some(record.workspace_id.clone())),
                request,
            )
            .await
    }
}

fn missing_checkout() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Select a Git project or provide its working directory.",
    )
}

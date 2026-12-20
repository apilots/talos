//! Project Worker-owned placement updates into the existing Session Timeline.
use super::TurnService;
use agent_protocol::AgentContext;
use futures_util::StreamExt;
use talos_agent_api::{
    AgentMessage, AgentSystemNotice, AgentTurnRef, SystemNoticeContent, TimelineSystemNotice,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    GitPlacement, GitPlacementStatus, TalosTimelineNoticeLevel, WorktreeCommand, WorktreeUpdate,
};

impl TurnService {
    pub(super) async fn prepare_placement(
        &self,
        session: &SessionRecord,
        identity: AgentTurnRef,
        placement: GitPlacement,
        input: &AgentMessage,
    ) -> TalosResult<AgentContext> {
        let sessions = &self.execution.sessions;
        let command = WorktreeCommand::Place { placement };
        let mut updates = sessions
            .worktree_updates(session, command, identity.turn_id.clone(), Some(input))
            .await?;
        let mut accepted = false;
        let result = async {
            while let Some(update) = updates.next().await {
                match update? {
                    WorktreeUpdate::Notice(notice) => {
                        accepted = true;
                        let level = if matches!(notice.status, GitPlacementStatus::Failed { .. }) {
                            TalosTimelineNoticeLevel::Error
                        } else {
                            TalosTimelineNoticeLevel::Info
                        };
                        self.execution
                            .publish_placement_notice(TimelineSystemNotice {
                                identity: identity.clone(),
                                occurred_at: chrono::Utc::now().timestamp(),
                                notice: AgentSystemNotice {
                                    level,
                                    content: SystemNoticeContent::GitPlacement(notice),
                                },
                            })
                            .await?;
                    }
                    WorktreeUpdate::Completed(result) => {
                        let session = sessions.prepare_execution(session).await?;
                        return sessions
                            .build_prepared_agent_context(
                                &session,
                                identity,
                                result.binding.map(|binding| binding.checkout_root),
                            )
                            .await;
                    }
                }
            }
            Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker placement ended without its result.",
            ))
        }
        .await;
        result.map_err(|error| {
            if accepted {
                WorkerPlacementAccepted::mark(error)
            } else {
                error
            }
        })
    }
}

/// A received Worker fact prevents rollback of its original product command.
#[derive(Debug)]
pub(crate) struct WorkerPlacementAccepted(TalosError);

impl WorkerPlacementAccepted {
    pub(super) fn mark(error: TalosError) -> TalosError {
        let source = error.clone();
        error.with_source(Self(source))
    }

    pub(crate) fn contains(error: &TalosError) -> bool {
        let mut source = std::error::Error::source(error);
        while let Some(current) = source {
            if current.is::<Self>() {
                return true;
            }
            source = current.source();
        }
        false
    }
}
impl std::fmt::Display for WorkerPlacementAccepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Worker placement was persisted before product admission.")
    }
}
impl std::error::Error for WorkerPlacementAccepted {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

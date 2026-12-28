//! Project execution-owned placement updates into the existing Session Timeline.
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
        let sessions = &self.sessions;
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
                        self.publish_placement_notice(TimelineSystemNotice {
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
                "Git placement ended without its result.",
            ))
        }
        .await;
        result.map_err(|error| {
            if accepted {
                PlacementAccepted::mark(error)
            } else {
                error
            }
        })
    }
}

/// A received execution fact prevents rollback of its original product command.
#[derive(Debug)]
pub(crate) struct PlacementAccepted(TalosError);

impl PlacementAccepted {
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
impl std::fmt::Display for PlacementAccepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git placement was persisted before product admission.")
    }
}
impl std::error::Error for PlacementAccepted {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl TurnService {
    pub(crate) async fn resume_worktree_task(
        &self,
        record: &SessionRecord,
        p: &talos_store::PendingWorktreeSwitch,
        message: &str,
        detail: &str,
    ) -> TalosResult<()> {
        let _lock = self.queue.lock_dispatch(&record.id).await;
        let mut context = self
            .sessions
            .build_agent_context(
                record,
                AgentTurnRef::new(&record.id, format!("turn_switch_{}", p.operation)),
            )
            .await?;
        let (peer, _) = self.authorize_automation(&mut context)?;
        let (binding, bind) = self.bind_automation_command(context, &peer).await?;
        let text=format!("{detail} Continue only the remaining task requested in Turn {} (message {}). The switch is complete. Do not repeat it.",p.turn,message);
        self.execution()
            .submit_local_input(
                &binding,
                &bind,
                talos_types::AgentUserInput {
                    content: vec![talos_types::AgentUserContent::Text { text }],
                },
                None,
                super::queue::LocalInputSource::Worktree(&p.operation),
                None,
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn dispatch_after_switch(&self, record: &SessionRecord) -> TalosResult<()> {
        let mut context = self
            .sessions
            .build_agent_context(record, AgentTurnRef::new(&record.id, ""))
            .await?;
        let (peer, _) = self.authorize_automation(&mut context)?;
        let (binding, bind) = self.bind_automation_command(context, &peer).await?;
        self.dispatch_user_queue_if_head(&binding, &bind).await?;
        Ok(())
    }
}

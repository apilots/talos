//! Timeline notices for Git creation share the admitted Turn identity.
use super::TurnService;
use crate::session::WorktreeDirective;
use agent_protocol::AgentContext;
use talos_agent_api::{
    AgentSystemNotice, AgentTurnRef, GitPlacementAction, GitPlacementNotice, GitPlacementStatus,
    SystemNoticeContent, TimelineSystemNotice,
};
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::{GitPlacement, TalosTimelineNoticeLevel};

impl TurnService {
    pub(super) async fn prepare_placement(
        &self,
        session: &SessionRecord,
        identity: AgentTurnRef,
        directive: WorktreeDirective,
        operation_id: uuid::Uuid,
    ) -> TalosResult<AgentContext> {
        let sessions = &self.execution.sessions;
        let session = sessions.prepare_execution(session).await?;
        match self.execution.placement_result(&identity).await? {
            Some(GitPlacementStatus::Failed { error }) => return Err(error.into()),
            Some(GitPlacementStatus::Succeeded { .. }) => {
                return sessions
                    .build_prepared_agent_context(&session, identity)
                    .await;
            }
            Some(GitPlacementStatus::Started) | None => {}
        }
        let creation = match &directive {
            WorktreeDirective::Place(GitPlacement::CreateBranch { name, .. }) => {
                Some((GitPlacementAction::Branch, name.clone()))
            }
            WorktreeDirective::Place(GitPlacement::CreateWorktree { .. }) => Some((
                GitPlacementAction::Worktree,
                format!("talos/{}", operation_id.simple()),
            )),
            WorktreeDirective::UseWorktree if session.worktree_binding.is_none() => Some((
                GitPlacementAction::Worktree,
                format!("talos/{}", operation_id.simple()),
            )),
            _ => None,
        };
        if let Some((action, _)) = &creation {
            self.execution
                .publish_placement_notice(notice(
                    &identity,
                    operation_id,
                    *action,
                    GitPlacementStatus::Started,
                ))
                .await?;
        }
        let applied = sessions
            .apply_worktree_directive(&session, directive, operation_id)
            .await;
        if let Some((action, branch)) = creation {
            let status = match &applied {
                Ok((_, directory)) => GitPlacementStatus::Succeeded {
                    branch,
                    checkout: (action == GitPlacementAction::Worktree)
                        .then(|| directory.to_string_lossy().into_owned()),
                },
                Err(error) => GitPlacementStatus::Failed {
                    error: error.to_api_error(),
                },
            };
            if let Err(error) = self
                .execution
                .publish_placement_notice(notice(&identity, operation_id, action, status))
                .await
            {
                let error = error.context("Persist a Git placement result notice.");
                if applied.is_ok() {
                    return Err(error);
                }
                talos_logging::report_error(&error);
            }
        }
        let (updated, _) = applied?;
        sessions
            .build_prepared_agent_context(&updated, identity)
            .await
    }
}

fn notice(
    identity: &AgentTurnRef,
    operation_id: uuid::Uuid,
    action: GitPlacementAction,
    status: GitPlacementStatus,
) -> TimelineSystemNotice {
    let level = if matches!(&status, GitPlacementStatus::Failed { .. }) {
        TalosTimelineNoticeLevel::Error
    } else {
        TalosTimelineNoticeLevel::Info
    };
    TimelineSystemNotice {
        identity: identity.clone(),
        occurred_at: chrono::Utc::now().timestamp(),
        notice: AgentSystemNotice {
            level,
            content: SystemNoticeContent::GitPlacement(GitPlacementNotice {
                operation_id: operation_id.to_string(),
                action,
                status,
            }),
        },
    }
}

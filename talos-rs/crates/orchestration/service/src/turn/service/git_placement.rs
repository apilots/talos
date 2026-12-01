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
        let resume_creation = match self.execution.placement_status(&identity).await? {
            Some(GitPlacementStatus::Failed { error }) => return Err(error.into()),
            Some(GitPlacementStatus::Succeeded { .. }) => {
                return sessions
                    .build_prepared_agent_context(
                        &session, identity, /* verified_checkout */ None,
                    )
                    .await;
            }
            Some(GitPlacementStatus::Started) => true,
            None => false,
        };
        let placement = match directive {
            WorktreeDirective::Place(placement) => placement,
            WorktreeDirective::UseWorktree
                if resume_creation || session.worktree_binding.is_none() =>
            {
                GitPlacement::CreateWorktree { base_ref: None }
            }
            WorktreeDirective::UseWorktree => {
                sessions.ensure_git_placement_idle(&session).await?;
                return sessions
                    .build_prepared_agent_context(
                        &session, identity, /* verified_checkout */ None,
                    )
                    .await;
            }
        };
        let creation = match &placement {
            GitPlacement::CreateBranch { name, .. } => {
                Some((GitPlacementAction::Branch, name.clone()))
            }
            GitPlacement::CreateWorktree { .. } => Some((
                GitPlacementAction::Worktree,
                crate::fs::worktree::managed_branch_name(operation_id),
            )),
            GitPlacement::CheckoutBranch { .. } | GitPlacement::BindWorktree { .. } => None,
        };
        if let Some((action, _)) = creation.as_ref().filter(|_| !resume_creation) {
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
            .apply_git_placement(&session, placement, operation_id)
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
        let (updated, checkout) = applied?;
        sessions
            .build_prepared_agent_context(&updated, identity, Some(checkout))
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

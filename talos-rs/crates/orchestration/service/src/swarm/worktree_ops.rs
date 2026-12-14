//! Isolated Swarm member worktree placement, landing, and land-before-remove operations.

use std::path::PathBuf;

use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_store::swarm::{
    AppendBoardPostParams, MemberStateUpdate, SwarmMemberRecord, SwarmRecord,
};
use talos_types::{
    GitPlacement, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmControlResult, SwarmEvidence,
    SwarmLandingEvidence, SwarmMemberActivityState, SwarmWorkspaceMode, WorktreeCommand,
    WorktreeLandResult, WorktreeResult, WorktreeUpdate,
};

use super::member_ops::now_ts;
use super::templates::{lookup_member_name, SwarmRoleTemplate};
use super::tool_actions::SwarmCaller;
use super::SwarmService;

impl SwarmService {
    pub(super) async fn handle_land_action(
        &self,
        caller: SwarmCaller,
        raw_member_name: &str,
        commit_message: Option<String>,
    ) -> TalosResult<SwarmControlResult> {
        let (swarm, caller_session, root_session, sender) = match caller {
            SwarmCaller::Coordinator { swarm, session } => {
                (swarm, session.clone(), session, "coordinator".to_owned())
            }
            SwarmCaller::Member {
                swarm,
                member,
                session,
            } => {
                if !SwarmRoleTemplate::for_role(member.role).can_land {
                    return Err(TalosError::new(
                        ErrorCode::PermissionDenied,
                        "Only the Coordinator or Integrator role can land member worktrees.",
                    ));
                }
                let root = self
                    .load_required_session(&swarm.coordinator_session_id)
                    .await?;
                (swarm, session, root, member.member_name)
            }
        };
        Self::require_active_swarm(&swarm)?;
        let name = lookup_member_name(raw_member_name);
        let member = self.load_required_member(&swarm.swarm_id, &name).await?;
        if member.activity_state == SwarmMemberActivityState::Removed {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("Swarm member '{name}' has already been removed."),
            ));
        }
        let landed = self
            .land_member_worktree(&caller_session, &root_session, &swarm.swarm_id, &member)
            .await?;
        self.store
            .update_member_worktree(
                &swarm.swarm_id,
                &member.member_name,
                None,
                None,
                Some(&landed.target_rev),
            )
            .await?;
        let landing = SwarmLandingEvidence {
            author_member: member.member_name.clone(),
            source_rev: landed.source_rev,
            target_rev: landed.target_rev.clone(),
            files_changed: landed.files_changed,
            insertions: landed.insertions,
            deletions: landed.deletions,
        };
        let note = commit_message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| {
                format!(
                    "Landed @{} ({} files, +{}, -{}) -> {}",
                    member.member_name,
                    landing.files_changed,
                    landing.insertions,
                    landing.deletions,
                    landing.target_rev
                )
            });
        let post = self
            .store
            .append_board_post(AppendBoardPostParams {
                swarm_id: swarm.swarm_id.clone(),
                sender,
                recipients: vec!["@all".into()],
                kind: SwarmBoardPostKind::Landing,
                outcome: Some(SwarmBoardPostOutcome::Done),
                reply_to_seq: None,
                body: note,
                evidence: Some(SwarmEvidence {
                    landing: Some(landing.clone()),
                    commit_rev: Some(landing.target_rev.clone()),
                    ..Default::default()
                }),
                created_at: now_ts(),
                wake_coordinator: false,
            })
            .await?;
        self.wake();
        Ok(SwarmControlResult::Land {
            swarm_id: swarm.swarm_id,
            member_name: member.member_name,
            landing,
            post_seq: post.seq,
        })
    }

    pub(super) async fn handle_kill_action(
        &self,
        swarm: &SwarmRecord,
        coord_session: &SessionRecord,
        raw_member_name: &str,
        force_discard: bool,
    ) -> TalosResult<SwarmControlResult> {
        let name = lookup_member_name(raw_member_name);
        let member = self.load_required_member(&swarm.swarm_id, &name).await?;
        if member.activity_state == SwarmMemberActivityState::Removed {
            return Ok(SwarmControlResult::Kill {
                member: self.member_to_info(&member).await?,
            });
        }
        let child_session = self.load_required_session(&member.session_id).await?;
        if let Some(active) = self.turns.refresh_active_turn(&child_session).await? {
            self.interrupt_turn_checked(&child_session, &active.identity.turn_id)
                .await?;
        }
        self.remove_member_worktree(
            coord_session,
            &child_session,
            &swarm.swarm_id,
            &member,
            force_discard,
        )
        .await?;
        self.resume_pending
            .lock()
            .expect("swarm resume lock")
            .remove(&(swarm.swarm_id.clone(), member.member_name.clone()));
        let removed = self
            .store
            .update_member_state(MemberStateUpdate {
                swarm_id: swarm.swarm_id.clone(),
                member_name: member.member_name,
                activity_state: SwarmMemberActivityState::Removed,
                pause_reason: None,
                pending_turn_id: None,
                pending_action_id: None,
                removed_at: Some(now_ts()),
            })
            .await?;
        self.wake();
        Ok(SwarmControlResult::Kill {
            member: self.member_to_info(&removed).await?,
        })
    }

    pub(super) async fn place_member_worktree(
        &self,
        root_session: &SessionRecord,
        child_session: &SessionRecord,
        swarm_id: &str,
    ) -> TalosResult<Option<String>> {
        let mut target_record = child_session.clone();
        if let Some(root_dir) = self
            .sessions
            .resolve_working_directory(root_session)
            .await?
        {
            target_record.current_directory = Some(root_dir);
        }
        let op_id = format!("swarm_place_{swarm_id}_{}", child_session.id);
        let result = self
            .run_worktree_command(
                &target_record,
                WorktreeCommand::Place {
                    placement: GitPlacement::CreateWorktree { base_ref: None },
                },
                op_id,
            )
            .await?;
        Ok(result
            .binding
            .map(|b| b.checkout_root.to_string_lossy().into_owned()))
    }

    async fn land_member_worktree(
        &self,
        caller_session: &SessionRecord,
        root_session: &SessionRecord,
        swarm_id: &str,
        member: &SwarmMemberRecord,
    ) -> TalosResult<WorktreeLandResult> {
        if member.workspace_mode != SwarmWorkspaceMode::Worktree {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!(
                    "Member '{}' does not use an isolated worktree.",
                    member.member_name
                ),
            ));
        }
        let checkout = member.worktree_checkout_root.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                format!(
                    "Member '{}' has no bound worktree checkout.",
                    member.member_name
                ),
            )
        })?;
        let mut target_record = caller_session.clone();
        if caller_session.id != root_session.id {
            if let Some(root_dir) = self
                .sessions
                .resolve_working_directory(root_session)
                .await?
            {
                target_record.current_directory = Some(root_dir);
            }
        }
        let op_id = format!(
            "swarm_land_{swarm_id}_{}_{}",
            member.member_name,
            uuid::Uuid::now_v7().simple()
        );
        let result = self
            .run_worktree_command(
                &target_record,
                WorktreeCommand::Land {
                    checkout: PathBuf::from(checkout),
                    target_branch_or_rev: None,
                },
                op_id,
            )
            .await?;
        result.land.ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Worker worktree land operation returned no land summary.",
            )
        })
    }

    async fn remove_member_worktree(
        &self,
        root_session: &SessionRecord,
        child_session: &SessionRecord,
        swarm_id: &str,
        member: &SwarmMemberRecord,
        force_discard: bool,
    ) -> TalosResult<()> {
        if member.workspace_mode != SwarmWorkspaceMode::Worktree {
            return Ok(());
        }
        let Some(checkout) = member.worktree_checkout_root.as_deref() else {
            return Ok(());
        };
        let target_rev = if force_discard {
            None
        } else if let Some(landed) = member.landed_rev.clone() {
            Some(landed)
        } else if let Some(branch_ref) = self.resolve_root_branch_ref(root_session).await? {
            Some(branch_ref)
        } else {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Member worktree has not been landed; land changes or pass force_discard to remove.",
            ));
        };
        let mut target_record = child_session.clone();
        if let Some(root_dir) = self
            .sessions
            .resolve_working_directory(root_session)
            .await?
        {
            target_record.current_directory = Some(root_dir);
        }
        let op_id = format!(
            "swarm_rm_{swarm_id}_{}_{}",
            member.member_name,
            uuid::Uuid::now_v7().simple()
        );
        self.run_worktree_command(
            &target_record,
            WorktreeCommand::Remove {
                checkout: PathBuf::from(checkout),
                delete_branch: false,
                target_rev,
                force_discard,
            },
            op_id,
        )
        .await?;
        Ok(())
    }

    async fn resolve_root_branch_ref(
        &self,
        root_session: &SessionRecord,
    ) -> TalosResult<Option<String>> {
        let Some(root_dir) = self
            .sessions
            .resolve_working_directory(root_session)
            .await?
        else {
            return Ok(None);
        };
        let canonical_root = tokio::fs::canonicalize(&root_dir).await.unwrap_or(root_dir);
        let listed = self
            .run_worktree_command(root_session, WorktreeCommand::List, String::new())
            .await?;
        Ok(listed
            .worktrees
            .into_iter()
            .find(|entry| entry.checkout == canonical_root)
            .and_then(|entry| entry.branch))
    }

    pub(super) async fn run_worktree_command(
        &self,
        record: &SessionRecord,
        command: WorktreeCommand,
        operation_id: String,
    ) -> TalosResult<WorktreeResult> {
        let mut updates = self
            .sessions
            .worktree_updates(record, command, operation_id)
            .await?;
        while let Some(update) = updates.next().await {
            if let WorktreeUpdate::Completed(result) = update? {
                return Ok(result);
            }
        }
        Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Worker worktree operation ended without a result.",
        ))
    }
}

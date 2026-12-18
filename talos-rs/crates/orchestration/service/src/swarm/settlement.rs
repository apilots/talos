//! Turn settlement and user-action approval callbacks for Swarm sessions.

use talos_agent_api::{ActiveTurnState, AgentEvent, AgentEventPayload, AgentInterruptOutcome};
use talos_agent_store::swarm::{AppendBoardPostParams, MemberStateUpdate, SwarmMemberRecord};
use talos_error::{ApiError, ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmMemberActivityState, SwarmStatus,
};

use super::SwarmService;

impl SwarmService {
    /// Persist member/coordinator state transitions on turn settlement and wake the reconciler.
    pub(crate) async fn on_turn_settled(&self, event: &AgentEvent) -> TalosResult<()> {
        let session_id = &event.identity.session_id;
        let turn_id = &event.identity.turn_id;

        match &event.payload {
            AgentEventPayload::WaitingForInput(pending) => {
                let _guard = self.settlement_lock.lock().await;
                let Some(member) = self.store.get_member_by_session(session_id).await? else {
                    return Ok(());
                };
                if member.activity_state == SwarmMemberActivityState::Removed {
                    return Ok(());
                }
                self.store
                    .update_member_state(MemberStateUpdate {
                        swarm_id: member.swarm_id,
                        member_name: member.member_name,
                        activity_state: SwarmMemberActivityState::PausedApproval,
                        pause_reason: None,
                        pending_turn_id: Some(turn_id.clone()),
                        pending_action_id: Some(pending.action_id().to_owned()),
                        removed_at: None,
                    })
                    .await?;
                self.wake();
            }
            AgentEventPayload::TurnCompleted(_) => {
                let _guard = self.settlement_lock.lock().await;
                if let Some(member) = self.store.get_member_by_session(session_id).await? {
                    if member.activity_state != SwarmMemberActivityState::Removed {
                        self.store
                            .update_member_state(MemberStateUpdate {
                                swarm_id: member.swarm_id,
                                member_name: member.member_name,
                                activity_state: SwarmMemberActivityState::Waiting,
                                pause_reason: None,
                                pending_turn_id: None,
                                pending_action_id: None,
                                removed_at: None,
                            })
                            .await?;
                    }
                    self.wake();
                } else if self
                    .store
                    .get_active_or_pending_for_session(session_id)
                    .await?
                    .is_some()
                {
                    self.wake();
                }
            }
            AgentEventPayload::TurnFailed(failed) => {
                let _guard = self.settlement_lock.lock().await;
                if let Some(member) = self.store.get_member_by_session(session_id).await? {
                    self.apply_member_turn_failure(
                        &member,
                        turn_id,
                        &failed.error,
                        event.occurred_at,
                    )
                    .await?;
                    self.wake();
                } else if self
                    .store
                    .get_active_or_pending_for_session(session_id)
                    .await?
                    .is_some()
                {
                    self.wake();
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Transition a `paused_approval` member back to `working` once user action resumes.
    pub(crate) async fn on_user_action_resumed(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> TalosResult<()> {
        let _guard = self.settlement_lock.lock().await;
        let Some(member) = self.store.get_member_by_session(session_id).await? else {
            return Ok(());
        };
        if member.activity_state != SwarmMemberActivityState::PausedApproval {
            return Ok(());
        }
        let still_active = self
            .turns
            .canonical_active_turn(session_id)
            .await?
            .is_some_and(|active| {
                active.identity.turn_id == turn_id
                    && active.state != ActiveTurnState::WaitingForInput
            });
        if still_active {
            self.store
                .update_member_state(MemberStateUpdate {
                    swarm_id: member.swarm_id,
                    member_name: member.member_name,
                    activity_state: SwarmMemberActivityState::Working,
                    pause_reason: None,
                    pending_turn_id: Some(turn_id.to_owned()),
                    pending_action_id: None,
                    removed_at: None,
                })
                .await?;
            self.wake();
        }
        Ok(())
    }

    /// Shared idempotent failure mapper used by both live settlement and crash-recovery reconciliation.
    pub(super) async fn apply_member_turn_failure(
        &self,
        member: &SwarmMemberRecord,
        turn_id: &str,
        error: &ApiError,
        occurred_at: i64,
    ) -> TalosResult<()> {
        if member.activity_state == SwarmMemberActivityState::Removed {
            return Ok(());
        }
        let target_state = match error.code {
            ErrorCode::UsageLimitExceeded => SwarmMemberActivityState::PausedQuota,
            ErrorCode::Unauthenticated => SwarmMemberActivityState::PausedAuth,
            _ => SwarmMemberActivityState::Waiting,
        };
        let is_pause = matches!(
            target_state,
            SwarmMemberActivityState::PausedQuota | SwarmMemberActivityState::PausedAuth
        );
        let already_in_same_pause = is_pause && member.activity_state == target_state;

        let updated = self
            .store
            .update_member_state(MemberStateUpdate {
                swarm_id: member.swarm_id.clone(),
                member_name: member.member_name.clone(),
                activity_state: target_state,
                pause_reason: is_pause.then(|| error.message.clone()),
                pending_turn_id: None,
                pending_action_id: None,
                removed_at: None,
            })
            .await?;

        if updated.activity_state == target_state && is_pause && !already_in_same_pause {
            if let Some(swarm) = self.store.get_swarm(&member.swarm_id).await? {
                if swarm.status == SwarmStatus::Active {
                    let label = if target_state == SwarmMemberActivityState::PausedQuota {
                        "quota limit"
                    } else {
                        "authentication required"
                    };
                    let post = self
                        .store
                        .append_board_post(AppendBoardPostParams {
                            swarm_id: member.swarm_id.clone(),
                            sender: member.member_name.clone(),
                            recipients: vec!["@coordinator".into()],
                            kind: SwarmBoardPostKind::Update,
                            outcome: Some(SwarmBoardPostOutcome::Blocked),
                            reply_to_seq: None,
                            body: format!(
                                "@{} paused ({label}) on turn {turn_id}: {}",
                                member.member_name, error.message
                            ),
                            evidence: None,
                            created_at: occurred_at.max(1),
                            wake_coordinator: true,
                        })
                        .await?;
                    self.store
                        .mark_member_read(&member.swarm_id, &member.member_name, post.seq)
                        .await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn interrupt_all_active_members(&self, swarm_id: &str) -> TalosResult<()> {
        for member in self.store.list_members(swarm_id).await? {
            if member.activity_state == SwarmMemberActivityState::Removed {
                continue;
            }
            if let Some(child_session) = self.sessions.load_record(&member.session_id).await? {
                if let Some(active) = self.turns.refresh_active_turn(&child_session).await? {
                    self.interrupt_turn_checked(&child_session, &active.identity.turn_id)
                        .await?;
                }
            }
            if matches!(
                member.activity_state,
                SwarmMemberActivityState::Working | SwarmMemberActivityState::PausedApproval
            ) {
                self.store
                    .update_member_state(MemberStateUpdate {
                        swarm_id: swarm_id.to_owned(),
                        member_name: member.member_name,
                        activity_state: SwarmMemberActivityState::Waiting,
                        pause_reason: None,
                        pending_turn_id: None,
                        pending_action_id: None,
                        removed_at: None,
                    })
                    .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn interrupt_turn_checked(
        &self,
        session: &SessionRecord,
        turn_id: &str,
    ) -> TalosResult<()> {
        let mut attempts = 0u32;
        loop {
            match self.turns.interrupt_canonical_turn(session, turn_id).await {
                Ok(AgentInterruptOutcome::Cancelled | AgentInterruptOutcome::Completed) => {
                    return Ok(())
                }
                Ok(AgentInterruptOutcome::CleanupUnconfirmed { task_count }) => {
                    return Err(TalosError::new(
                        ErrorCode::RunCleanupUnconfirmed,
                        format!("Turn cleanup is unconfirmed for {task_count} task(s)."),
                    ))
                }
                // A turn that is still being admitted or settled briefly holds the session's
                // live-execution slot; retry until it is interruptible or no longer active.
                Err(err)
                    if err.is_code(ErrorCode::ActiveTurnRunning)
                        && attempts < INTERRUPT_RETRY_ATTEMPTS =>
                {
                    attempts += 1;
                    tokio::time::sleep(INTERRUPT_RETRY_DELAY).await;
                    match self.turns.refresh_active_turn(session).await? {
                        Some(active) if active.identity.turn_id == turn_id => {}
                        _ => return Ok(()),
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
}

const INTERRUPT_RETRY_ATTEMPTS: u32 = 40;
const INTERRUPT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(25);

//! Event-driven `SwarmReconciler` implementing `talos_guard_task::GuardTask`.

use std::sync::Weak;

use talos_agent_api::{ActiveTurnState, AgentEventPayload};
use talos_agent_store::swarm::{MemberStateUpdate, SwarmMemberRecord, SwarmRecord};
use talos_error::{ErrorCode, TalosResult};
use talos_guard_task::{GuardTask, GuardTaskContext};
use talos_types::{SwarmBoardPost, SwarmBoardPostKind, SwarmMemberActivityState, SwarmStatus};

use super::member_ops::now_ts;
use super::prompt_builder::{build_member_wakeup_prompt, post_mentions_member};
use super::SwarmService;

pub struct SwarmReconciler {
    service: Weak<SwarmService>,
}

impl SwarmReconciler {
    pub(super) fn new(service: Weak<SwarmService>) -> Self {
        Self { service }
    }
}

impl GuardTask for SwarmReconciler {
    async fn run(&self, context: GuardTaskContext) -> TalosResult<()> {
        let Some(service) = self.service.upgrade() else {
            return Ok(());
        };
        service.reconcile_all(Some(&context), now_ts()).await
    }
}

impl SwarmService {
    #[cfg(feature = "test-support")]
    pub async fn reconcile_now(&self) -> TalosResult<()> {
        self.reconcile_all(None, now_ts()).await
    }

    #[cfg(feature = "test-support")]
    pub async fn reconcile_at(&self, now: i64) -> TalosResult<()> {
        self.reconcile_all(None, now).await
    }

    pub(super) async fn reconcile_all(
        &self,
        context: Option<&GuardTaskContext>,
        now: i64,
    ) -> TalosResult<()> {
        let _guard = self.reconcile_lock.lock().await;
        for swarm in self.store.list_pending_cancellations().await? {
            if context.is_some_and(GuardTaskContext::is_cancelled) {
                return Ok(());
            }
            if let Err(error) = self.settle_cancellation(&swarm).await {
                talos_logging::report_error(&error);
            }
        }
        // Step 1: Load active swarms.
        let active_swarms = self
            .store
            .list_swarms_by_status(SwarmStatus::Active)
            .await?;
        for swarm in active_swarms {
            if context.is_some_and(GuardTaskContext::is_cancelled) {
                break;
            }
            if let Err(error) = self.reconcile_one_swarm(swarm, now).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }

    async fn reconcile_one_swarm(&self, swarm: SwarmRecord, now: i64) -> TalosResult<()> {
        let Some(swarm) = self.store.get_swarm(&swarm.swarm_id).await? else {
            return Ok(());
        };
        if swarm.status != SwarmStatus::Active || swarm.cancel_reason.is_some() {
            return Ok(());
        }
        let Some(coordinator) = self
            .sessions
            .load_record(&swarm.coordinator_session_id)
            .await?
        else {
            return Ok(());
        };
        if self.ensure_local_worker(&coordinator).is_err() {
            return Ok(());
        }

        // Step 2: Reconcile member states on the owning Worker.
        self.reconcile_member_states(&swarm.swarm_id).await?;

        // Step 3: FIFO wake waiting/resumable members within effective_max_concurrency.
        let woke_member = self.dispatch_member_wakeups(&swarm, now).await?;

        // Step 4: Coalesce Coordinator wakeups when idle.
        let woke_coord = self.reconcile_coordinator_wakeup(&swarm.swarm_id).await?;

        // Step 5: 0-token Stall Monitor on quiescent swarms.
        if !woke_member && !woke_coord {
            self.reconcile_stall_monitor(&swarm.swarm_id, now).await?;
        }
        Ok(())
    }

    async fn reconcile_member_states(&self, swarm_id: &str) -> TalosResult<()> {
        let members = self.store.list_members(swarm_id).await?;
        for member in members {
            if member.activity_state == SwarmMemberActivityState::Removed {
                continue;
            }
            let Some(child_session) = self.sessions.load_record(&member.session_id).await? else {
                continue;
            };
            self.ensure_local_worker(&child_session)?;
            if member.activity_state == SwarmMemberActivityState::Working
                && self
                    .turns
                    .read_active_turn(&child_session.id)
                    .await?
                    .is_none()
            {
                let _ = self.turns.settle_pending_if_idle(&child_session.id).await;
            }
            let Some(current) = self.store.get_member(swarm_id, &member.member_name).await? else {
                continue;
            };
            if current.activity_state == SwarmMemberActivityState::Removed {
                continue;
            }
            match self.turns.read_active_turn(&child_session.id).await? {
                Some(active) if active.state == ActiveTurnState::WaitingForInput => {
                    if current.activity_state != SwarmMemberActivityState::PausedApproval
                        || current.pending_turn_id.as_deref() != Some(active.turn_id.as_str())
                        || current.pending_action_id != active.action_id
                    {
                        let _lock = self.settlement_lock.lock().await;
                        self.store
                            .update_member_state(MemberStateUpdate {
                                swarm_id: swarm_id.to_owned(),
                                member_name: current.member_name,
                                activity_state: SwarmMemberActivityState::PausedApproval,
                                pause_reason: None,
                                pending_turn_id: Some(active.turn_id),
                                pending_action_id: active.action_id,
                                removed_at: None,
                            })
                            .await?;
                    }
                }
                Some(active) => {
                    if current.activity_state != SwarmMemberActivityState::Working
                        || current.pending_turn_id.as_deref() != Some(active.turn_id.as_str())
                    {
                        let _lock = self.settlement_lock.lock().await;
                        self.store
                            .update_member_state(MemberStateUpdate {
                                swarm_id: swarm_id.to_owned(),
                                member_name: current.member_name,
                                activity_state: SwarmMemberActivityState::Working,
                                pause_reason: None,
                                pending_turn_id: Some(active.turn_id),
                                pending_action_id: None,
                                removed_at: None,
                            })
                            .await?;
                    }
                }
                None if matches!(
                    current.activity_state,
                    SwarmMemberActivityState::Working | SwarmMemberActivityState::PausedApproval
                ) =>
                {
                    let _lock = self.settlement_lock.lock().await;
                    let matching_terminal = || async {
                        Ok::<_, talos_error::TalosError>(
                            self.timeline
                                .get_latest_terminal_event(&child_session.id)
                                .await?
                                .filter(|event| {
                                    current.pending_turn_id.as_ref()
                                        == Some(&event.identity.turn_id)
                                }),
                        )
                    };
                    let mut terminal = matching_terminal().await?;
                    if terminal.is_none() {
                        // Admission may lag. Only release the slot after the
                        // ordinary Turn owner confirms the Session is idle.
                        if self
                            .turns
                            .refresh_active_turn(&child_session)
                            .await?
                            .is_some()
                        {
                            continue;
                        }
                        // Preserve a matching failure that arrived during refresh;
                        // an earlier Turn must never pause the current one.
                        terminal = matching_terminal().await?;
                    }
                    if let Some(term) = terminal {
                        if let AgentEventPayload::TurnFailed(failed) = &term.payload {
                            self.apply_member_turn_failure(
                                &current,
                                &term.identity.turn_id,
                                &failed.error,
                                term.occurred_at,
                            )
                            .await?;
                            continue;
                        }
                    }
                    self.store
                        .update_member_state(MemberStateUpdate {
                            swarm_id: swarm_id.to_owned(),
                            member_name: current.member_name,
                            activity_state: SwarmMemberActivityState::Waiting,
                            pause_reason: None,
                            pending_turn_id: None,
                            pending_action_id: None,
                            removed_at: None,
                        })
                        .await?;
                }
                None => {}
            }
        }
        Ok(())
    }

    async fn dispatch_member_wakeups(&self, swarm: &SwarmRecord, now: i64) -> TalosResult<bool> {
        if self.is_swarm_budget_exceeded(swarm, now).await? {
            return Ok(false);
        }
        let members = self.store.list_members(&swarm.swarm_id).await?;
        let effective_max = swarm
            .max_concurrency
            .min(self.max_active_subagent_turns.get()) as usize;
        let mut working_count = members
            .iter()
            .filter(|m| m.activity_state == SwarmMemberActivityState::Working)
            .count();
        if working_count >= effective_max {
            return Ok(false);
        }

        let min_read = members
            .iter()
            .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
            .map(|m| m.last_read_seq)
            .min()
            .unwrap_or(swarm.latest_seq);
        let posts = self.load_posts_after(&swarm.swarm_id, min_read).await?;

        let mut candidates: Vec<(u64, bool, SwarmMemberRecord)> = Vec::new();
        for member in members {
            if !matches!(
                member.activity_state,
                SwarmMemberActivityState::Waiting
                    | SwarmMemberActivityState::PausedQuota
                    | SwarmMemberActivityState::PausedAuth
            ) {
                continue;
            }
            let explicit_resume = self
                .resume_pending
                .lock()
                .expect("swarm resume lock")
                .contains(&(swarm.swarm_id.clone(), member.member_name.clone()));
            if explicit_resume {
                candidates.push((0, true, member));
                continue;
            }
            let paused_quota_or_auth = matches!(
                member.activity_state,
                SwarmMemberActivityState::PausedQuota | SwarmMemberActivityState::PausedAuth
            );
            let trigger_seq = posts
                .iter()
                .filter(|p| p.seq > member.last_read_seq && p.sender != member.member_name)
                .filter(|p| !(p.kind == SwarmBoardPostKind::Update && p.recipients.is_empty()))
                .filter(|p| !(paused_quota_or_auth && p.sender == "monitor"))
                .find(|p| post_mentions_member(p, &member))
                .map(|p| p.seq);
            if let Some(seq) = trigger_seq {
                candidates.push((seq, false, member));
            }
        }
        candidates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.2.created_at.cmp(&b.2.created_at))
                .then_with(|| a.2.member_name.cmp(&b.2.member_name))
        });

        let mut woke_any = false;
        for (_, explicit_resume, member) in candidates {
            if working_count >= effective_max {
                break;
            }
            let Some(child_session) = self.sessions.load_record(&member.session_id).await? else {
                continue;
            };
            let unread: Vec<SwarmBoardPost> = posts
                .iter()
                .filter(|p| p.seq > member.last_read_seq)
                .cloned()
                .collect();
            self.ensure_local_worker(&child_session)?;
            let first_turn = child_session.latest_turn_seq == 0 && member.last_read_seq == 0;
            let (prompt, consumed_seq) =
                build_member_wakeup_prompt(swarm, &member, first_turn, explicit_resume, &unread);
            let prev_state = member.activity_state;
            let prev_reason = member.pause_reason.clone();
            self.store
                .update_member_state(MemberStateUpdate {
                    swarm_id: swarm.swarm_id.clone(),
                    member_name: member.member_name.clone(),
                    activity_state: SwarmMemberActivityState::Working,
                    pause_reason: None,
                    pending_turn_id: None,
                    pending_action_id: None,
                    removed_at: None,
                })
                .await?;
            match self.submit_swarm_session_turn(&child_session, prompt).await {
                Ok(turn_id) => {
                    self.record_member_turn(&swarm.swarm_id, &member.member_name, turn_id)
                        .await?;
                    self.resume_pending
                        .lock()
                        .expect("swarm resume lock")
                        .remove(&(swarm.swarm_id.clone(), member.member_name.clone()));
                    if consumed_seq > member.last_read_seq {
                        self.store
                            .mark_member_read(&swarm.swarm_id, &member.member_name, consumed_seq)
                            .await?;
                    }
                    working_count += 1;
                    woke_any = true;
                }
                Err(err) => {
                    let _ = self
                        .store
                        .update_member_state(MemberStateUpdate {
                            swarm_id: swarm.swarm_id.clone(),
                            member_name: member.member_name,
                            activity_state: prev_state,
                            pause_reason: prev_reason,
                            pending_turn_id: None,
                            pending_action_id: None,
                            removed_at: None,
                        })
                        .await;
                    if err.is_code(ErrorCode::SessionBudgetExceeded)
                        || err.is_code(ErrorCode::ActiveTurnRunning)
                        || err.is_code(ErrorCode::SessionHeld)
                    {
                        break;
                    }
                    talos_logging::report_error(&err);
                }
            }
        }
        Ok(woke_any)
    }
}

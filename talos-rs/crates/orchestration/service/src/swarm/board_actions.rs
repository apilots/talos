//! `Complete`, `BoardPost`, and `BoardRead` tool handlers.

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::swarm::{AppendBoardPostParams, BoardListQuery, SwarmRecord};
use talos_types::{
    SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmCheckEvidence, SwarmControlResult,
    SwarmEvidence, SwarmMemberActivityState, SwarmStatus,
};

use super::member_ops::now_ts;
use super::templates::{canonical_recipients, normalize_recipient_filter, should_wake_coordinator};
use super::tool_actions::SwarmCaller;
use super::SwarmService;

impl SwarmService {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_complete_action(
        &self,
        swarm: &SwarmRecord,
        turn_id: &str,
        summary: String,
        failed: bool,
        failed_checks: Vec<String>,
        skipped_checks: Vec<String>,
        open_blockers: Vec<String>,
        evidence: Option<SwarmEvidence>,
    ) -> TalosResult<SwarmControlResult> {
        Self::require_active_swarm(swarm)?;
        if summary.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Completion summary must not be empty.",
            ));
        }
        let mut ev = evidence.unwrap_or_default();
        for cmd in failed_checks {
            if !ev.checks.iter().any(|c| c.command == cmd) {
                ev.checks.push(SwarmCheckEvidence {
                    command: cmd,
                    passed: false,
                    summary: None,
                });
            }
        }
        for skipped in skipped_checks {
            if !ev.skipped_checks.contains(&skipped) {
                ev.skipped_checks.push(skipped);
            }
        }
        for blocker in open_blockers {
            if !ev.open_blockers.contains(&blocker) {
                ev.open_blockers.push(blocker);
            }
        }
        let status = if failed {
            SwarmStatus::Failed
        } else {
            SwarmStatus::Completed
        };
        let outcome = if failed {
            SwarmBoardPostOutcome::Failed
        } else {
            SwarmBoardPostOutcome::Done
        };
        self.store
            .update_swarm_status(&swarm.swarm_id, status, Some(now_ts()))
            .await?;
        self.store
            .set_coordinator_wakeup(&swarm.swarm_id, false)
            .await?;
        self.interrupt_all_active_members(&swarm.swarm_id).await?;
        let post = self
            .store
            .append_board_post(AppendBoardPostParams {
                swarm_id: swarm.swarm_id.clone(),
                sender: "coordinator".into(),
                recipients: vec!["@all".into()],
                kind: SwarmBoardPostKind::Summary,
                outcome: Some(outcome),
                reply_to_seq: None,
                body: summary.clone(),
                evidence: Some(ev),
                created_at: now_ts(),
                wake_coordinator: false,
            })
            .await?;
        let updated = self
            .store
            .get_swarm(&swarm.swarm_id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found."))?;
        self.publish_swarm_card(&updated, Some(turn_id), Some(summary))
            .await?;
        Ok(SwarmControlResult::Complete {
            swarm: updated.to_summary(),
            summary_seq: post.seq,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_board_post(
        &self,
        caller: SwarmCaller,
        recipients: Vec<String>,
        kind: SwarmBoardPostKind,
        outcome: Option<SwarmBoardPostOutcome>,
        reply_to_seq: Option<u64>,
        body: String,
        evidence: Option<SwarmEvidence>,
    ) -> TalosResult<SwarmControlResult> {
        let (swarm, sender, member_read) = match &caller {
            SwarmCaller::Coordinator { swarm, .. } => (
                swarm,
                "coordinator",
                Some((true, swarm.coordinator_last_read_seq)),
            ),
            SwarmCaller::Member { swarm, member, .. } => (
                swarm,
                member.member_name.as_str(),
                Some((false, member.last_read_seq)),
            ),
        };
        Self::require_active_swarm(swarm)?;
        if body.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Board post body must not be empty.",
            ));
        }
        if let Some(reply) = reply_to_seq {
            if reply == 0 || reply > swarm.latest_seq {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    format!("replyToSeq {reply} does not reference an existing board post."),
                ));
            }
        }
        let known: Vec<String> = self
            .store
            .list_members(&swarm.swarm_id)
            .await?
            .into_iter()
            .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
            .map(|m| m.member_name)
            .collect();
        let recips = canonical_recipients(&recipients, &body, kind, &known);
        let wake_coord = should_wake_coordinator(sender, &recips, outcome);
        let post = self
            .store
            .append_board_post(AppendBoardPostParams {
                swarm_id: swarm.swarm_id.clone(),
                sender: sender.to_owned(),
                recipients: recips,
                kind,
                outcome,
                reply_to_seq,
                body,
                evidence,
                created_at: now_ts(),
                wake_coordinator: wake_coord,
            })
            .await?;
        if let Some((is_coord, prev_read)) = member_read {
            if prev_read + 1 == post.seq {
                if is_coord {
                    let _ = self
                        .store
                        .mark_coordinator_read(&swarm.swarm_id, post.seq, false)
                        .await;
                } else {
                    let _ = self
                        .store
                        .mark_member_read(&swarm.swarm_id, sender, post.seq)
                        .await;
                }
            }
        }
        self.wake();
        Ok(SwarmControlResult::BoardPost { post })
    }

    pub(super) async fn handle_board_read(
        &self,
        caller: SwarmCaller,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        limit: Option<u32>,
        sender: Option<String>,
        recipient: Option<String>,
    ) -> TalosResult<SwarmControlResult> {
        let swarm = Self::caller_swarm(&caller);
        let unfiltered_forward = before_seq.is_none() && sender.is_none() && recipient.is_none();
        let page = self
            .store
            .list_board_posts(BoardListQuery {
                swarm_id: swarm.swarm_id.clone(),
                after_seq,
                before_seq,
                limit: limit.unwrap_or(50),
                sender,
                recipient: recipient.map(|r| normalize_recipient_filter(&r)),
            })
            .await?;
        if unfiltered_forward {
            match &caller {
                SwarmCaller::Coordinator { swarm, .. }
                    if after_seq.unwrap_or(0) <= swarm.coordinator_last_read_seq =>
                {
                    let new_seq = page.posts.last().map_or(page.latest_seq, |p| p.seq);
                    if new_seq > swarm.coordinator_last_read_seq {
                        self.store
                            .mark_coordinator_read(&swarm.swarm_id, new_seq, !page.has_more)
                            .await?;
                    }
                }
                SwarmCaller::Member { swarm, member, .. }
                    if after_seq.unwrap_or(0) <= member.last_read_seq =>
                {
                    let new_seq = page.posts.last().map_or(page.latest_seq, |p| p.seq);
                    if new_seq > member.last_read_seq {
                        self.store
                            .mark_member_read(&swarm.swarm_id, &member.member_name, new_seq)
                            .await?;
                    }
                }
                _ => {}
            }
        }
        Ok(SwarmControlResult::BoardRead { page })
    }
}

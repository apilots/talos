//! 0-token Stall Monitor and reconciler turn/board dispatch helpers.

use talos_agent_store::swarm::{AppendBoardPostParams, BoardListQuery};
use talos_error::{ErrorCode, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    StartTurnResponse, SwarmBoardPost, SwarmBoardPostKind, SwarmBoardPostOutcome,
    SwarmMemberActivityState, SwarmStatus,
};

use super::member_ops::build_turn_request;
use super::prompt_builder::{build_coordinator_wakeup_prompt, select_stall_target};
use super::templates::should_wake_coordinator;
use super::SwarmService;
use crate::turn::await_admission;

impl SwarmService {
    pub(super) async fn reconcile_coordinator_wakeup(&self, swarm_id: &str) -> TalosResult<bool> {
        let Some(swarm) = self.store.get_swarm(swarm_id).await? else {
            return Ok(false);
        };
        if swarm.status != SwarmStatus::Active || !swarm.coordinator_wakeup_pending {
            return Ok(false);
        }
        let Some(coord_session) = self
            .sessions
            .load_record(&swarm.coordinator_session_id)
            .await?
        else {
            return Ok(false);
        };
        if self
            .turns
            .refresh_active_turn(&coord_session)
            .await?
            .is_some()
        {
            return Ok(false);
        }
        let members = self.store.list_members(swarm_id).await?;
        let unread = self
            .load_posts_after(swarm_id, swarm.coordinator_last_read_seq)
            .await?;
        let (prompt, consumed_seq) = build_coordinator_wakeup_prompt(&swarm, &members, &unread);
        match self.submit_swarm_session_turn(&coord_session, prompt).await {
            Ok(_) => {
                self.store
                    .mark_coordinator_read(swarm_id, consumed_seq, consumed_seq >= swarm.latest_seq)
                    .await?;
                Ok(true)
            }
            Err(err)
                if err.is_code(ErrorCode::ActiveTurnRunning)
                    || err.is_code(ErrorCode::Conflict)
                    || err.is_code(ErrorCode::SessionHeld) =>
            {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    pub(super) async fn reconcile_stall_monitor(
        &self,
        swarm_id: &str,
        now: i64,
    ) -> TalosResult<()> {
        let Some(swarm) = self.store.get_swarm(swarm_id).await? else {
            return Ok(());
        };
        if swarm.status != SwarmStatus::Active
            || swarm.coordinator_wakeup_pending
            || swarm.stall_notified_seq == Some(swarm.latest_seq)
        {
            return Ok(());
        }
        if now.saturating_sub(swarm.last_board_at.unwrap_or(swarm.created_at))
            < self.stall_timeout_secs()
        {
            return Ok(());
        }
        let members = self.store.list_members(swarm_id).await?;
        let active_members: Vec<_> = members
            .into_iter()
            .filter(|m| m.activity_state != SwarmMemberActivityState::Removed)
            .collect();
        if active_members.is_empty()
            || active_members
                .iter()
                .any(|m| m.activity_state == SwarmMemberActivityState::Working)
        {
            return Ok(());
        }
        if self
            .turns
            .canonical_active_turn(&swarm.coordinator_session_id)
            .await?
            .is_some()
        {
            return Ok(());
        }
        let recent = self
            .store
            .list_board_posts(BoardListQuery {
                swarm_id: swarm_id.to_owned(),
                after_seq: None,
                before_seq: Some(swarm.latest_seq.saturating_add(1)),
                limit: 50,
                sender: None,
                recipient: None,
            })
            .await?
            .posts;
        let (recipients, body) = select_stall_target(&active_members, &recent);
        let wake_coord =
            should_wake_coordinator("monitor", &recipients, Some(SwarmBoardPostOutcome::Stalled));
        let post = self
            .store
            .append_board_post(AppendBoardPostParams {
                swarm_id: swarm_id.to_owned(),
                sender: "monitor".into(),
                recipients,
                kind: SwarmBoardPostKind::Monitor,
                outcome: Some(SwarmBoardPostOutcome::Stalled),
                reply_to_seq: None,
                body,
                evidence: None,
                created_at: now,
                wake_coordinator: wake_coord,
            })
            .await?;
        self.store.mark_stall_notified(swarm_id, post.seq).await?;
        self.wake();
        Ok(())
    }

    pub(super) async fn load_posts_after(
        &self,
        swarm_id: &str,
        after_seq: u64,
    ) -> TalosResult<Vec<SwarmBoardPost>> {
        let mut cursor = after_seq;
        let mut all = Vec::new();
        loop {
            let page = self
                .store
                .list_board_posts(BoardListQuery {
                    swarm_id: swarm_id.to_owned(),
                    after_seq: Some(cursor),
                    before_seq: None,
                    limit: 200,
                    sender: None,
                    recipient: None,
                })
                .await?;
            let Some(last) = page.posts.last().map(|p| p.seq) else {
                break;
            };
            all.extend(page.posts);
            if !page.has_more {
                break;
            }
            cursor = last;
        }
        Ok(all)
    }

    pub(super) async fn submit_swarm_session_turn(
        &self,
        session: &SessionRecord,
        prompt: String,
    ) -> TalosResult<StartTurnResponse> {
        Self::ensure_local_worker(session)?;
        let turns = self.turns.clone();
        let record = session.clone();
        let req = build_turn_request(record.id.clone(), prompt);
        let agent_id = record.agent_id.clone();
        await_admission(self.turns.track_admission()?, async move {
            turns
                .submit_subagent_turn_owned(record, req, agent_id)
                .await
        })
        .await
    }
}

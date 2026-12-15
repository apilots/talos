//! Stateful Swarm mock fixtures for deterministic TUI unit tests.

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::{
    SwarmBoardListRequest, SwarmBoardListResponse, SwarmBoardPost, SwarmCancelRequest,
    SwarmCancelResponse, SwarmConfirmRequest, SwarmConfirmResponse, SwarmGetRequest,
    SwarmGetResponse, SwarmListRequest, SwarmListResponse, SwarmMemberActivityState,
    SwarmMemberInfo, SwarmMemberModelRequest, SwarmMemberModelResponse, SwarmMessageMemberRequest,
    SwarmMessageMemberResponse, SwarmResumeRequest, SwarmResumeResponse, SwarmStartRequest,
    SwarmStartResponse, SwarmStatus, SwarmSummary, DEFAULT_SWARM_MAX_CONCURRENCY,
};

use super::MockGatewayClient;

#[derive(Default)]
pub(crate) struct MockSwarmState {
    pub(crate) swarms: Vec<SwarmSummary>,
    pub(crate) members: Vec<SwarmMemberInfo>,
    pub(crate) board_posts: Vec<SwarmBoardPost>,
    pub(crate) start_requests: Vec<SwarmStartRequest>,
    pub(crate) confirm_requests: Vec<SwarmConfirmRequest>,
    pub(crate) board_requests: Vec<SwarmBoardListRequest>,
    pub(crate) direct_messages: Vec<SwarmMessageMemberRequest>,
    pub(crate) model_switches: Vec<SwarmMemberModelRequest>,
    pub(crate) cancel_requests: Vec<SwarmCancelRequest>,
    pub(crate) resume_requests: Vec<SwarmResumeRequest>,
    pub(crate) next_swarm_counter: u64,
}

impl MockGatewayClient {
    pub(super) fn mock_start_swarm(
        &self,
        request: SwarmStartRequest,
    ) -> TalosResult<SwarmStartResponse> {
        let mut state = self.state.lock().unwrap();
        state.swarm.start_requests.push(request.clone());
        state.swarm.next_swarm_counter += 1;
        let n = state.swarm.next_swarm_counter;
        let summary = SwarmSummary {
            swarm_id: format!("swarm_{n}"),
            coordinator_session_id: request.coordinator_session_id,
            title: request
                .title
                .unwrap_or_else(|| request.objective.chars().take(60).collect()),
            objective: request.objective,
            status: SwarmStatus::PendingConfirmation,
            plan_confirmed: false,
            plan_preview: None,
            max_concurrency: request
                .max_concurrency
                .unwrap_or(DEFAULT_SWARM_MAX_CONCURRENCY),
            budget: request.budget,
            latest_seq: 0,
            coordinator_last_read_seq: 0,
            last_board_at: None,
            created_at: n as i64,
            closed_at: None,
        };
        state.swarm.swarms.push(summary.clone());
        Ok(SwarmStartResponse { swarm: summary })
    }

    pub(super) fn mock_confirm_swarm(
        &self,
        request: SwarmConfirmRequest,
    ) -> TalosResult<SwarmConfirmResponse> {
        let mut state = self.state.lock().unwrap();
        state.swarm.confirm_requests.push(request.clone());
        let swarm = state
            .swarm
            .swarms
            .iter_mut()
            .find(|s| s.swarm_id == request.swarm_id)
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found"))?;
        swarm.status = SwarmStatus::Active;
        swarm.plan_confirmed = true;
        Ok(SwarmConfirmResponse {
            swarm: swarm.clone(),
        })
    }

    pub(super) fn mock_list_session_swarms(
        &self,
        request: SwarmListRequest,
    ) -> TalosResult<SwarmListResponse> {
        let state = self.state.lock().unwrap();
        let swarms = state
            .swarm
            .swarms
            .iter()
            .filter(|s| s.coordinator_session_id == request.coordinator_session_id)
            .cloned()
            .collect();
        Ok(SwarmListResponse { swarms })
    }

    pub(super) fn mock_get_swarm(&self, request: SwarmGetRequest) -> TalosResult<SwarmGetResponse> {
        let state = self.state.lock().unwrap();
        let swarm = state
            .swarm
            .swarms
            .iter()
            .find(|s| s.swarm_id == request.swarm_id)
            .cloned()
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found"))?;
        let members: Vec<SwarmMemberInfo> = state
            .swarm
            .members
            .iter()
            .filter(|m| m.swarm_id == request.swarm_id)
            .cloned()
            .collect();
        let pending_approval_count = members
            .iter()
            .filter(|m| m.activity_state == SwarmMemberActivityState::PausedApproval)
            .count() as u32;
        Ok(SwarmGetResponse {
            swarm,
            members,
            pending_approval_count,
        })
    }

    pub(super) fn mock_list_swarm_board(
        &self,
        request: SwarmBoardListRequest,
    ) -> TalosResult<SwarmBoardListResponse> {
        let mut state = self.state.lock().unwrap();
        state.swarm.board_requests.push(request.clone());
        let latest_seq = state
            .swarm
            .board_posts
            .iter()
            .filter(|p| p.swarm_id == request.swarm_id)
            .map(|p| p.seq)
            .max()
            .unwrap_or(0);
        let sender_filter = request
            .sender
            .as_deref()
            .map(|s| s.trim_start_matches('@').to_string());
        let recipient_filter = request
            .recipient
            .as_deref()
            .map(|r| r.trim_start_matches('@').to_string());
        let mut posts: Vec<SwarmBoardPost> = state
            .swarm
            .board_posts
            .iter()
            .filter(|p| p.swarm_id == request.swarm_id)
            .filter(|p| request.after_seq.is_none_or(|after| p.seq > after))
            .filter(|p| request.before_seq.is_none_or(|before| p.seq < before))
            .filter(|p| {
                sender_filter
                    .as_deref()
                    .is_none_or(|s| p.sender.trim_start_matches('@') == s)
            })
            .filter(|p| {
                recipient_filter.as_deref().is_none_or(|r| {
                    p.recipients
                        .iter()
                        .any(|entry| entry.trim_start_matches('@') == r)
                })
            })
            .cloned()
            .collect();
        posts.sort_by_key(|p| p.seq);
        let limit = request.limit.unwrap_or(50) as usize;
        let has_more = posts.len() > limit;
        if has_more {
            if request.before_seq.is_some() {
                let start = posts.len() - limit;
                posts = posts.split_off(start);
            } else {
                posts.truncate(limit);
            }
        }
        Ok(SwarmBoardListResponse {
            swarm_id: request.swarm_id,
            latest_seq,
            posts,
            has_more,
        })
    }

    pub(super) fn mock_message_swarm_member(
        &self,
        request: SwarmMessageMemberRequest,
    ) -> TalosResult<SwarmMessageMemberResponse> {
        let mut state = self.state.lock().unwrap();
        let target = request.member_name.trim_start_matches('@').to_string();
        let member = state
            .swarm
            .members
            .iter()
            .find(|m| m.swarm_id == request.swarm_id && m.member_name == target)
            .cloned()
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Member not found"))?;
        state.swarm.direct_messages.push(request.clone());
        Ok(SwarmMessageMemberResponse {
            swarm_id: request.swarm_id,
            member_name: member.member_name,
            session_id: member.session_id,
            turn_id: Some("turn-direct-1".to_string()),
            accepted: true,
        })
    }

    pub(super) fn mock_switch_swarm_member_model(
        &self,
        request: SwarmMemberModelRequest,
    ) -> TalosResult<SwarmMemberModelResponse> {
        let mut state = self.state.lock().unwrap();
        let target = request.member_name.trim_start_matches('@').to_string();
        state.swarm.model_switches.push(request.clone());
        let member = state
            .swarm
            .members
            .iter_mut()
            .find(|m| m.swarm_id == request.swarm_id && m.member_name == target)
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Member not found"))?;
        member.model_selection = Some(request.model_selection);
        Ok(SwarmMemberModelResponse {
            member: member.clone(),
        })
    }

    pub(super) fn mock_cancel_swarm(
        &self,
        request: SwarmCancelRequest,
    ) -> TalosResult<SwarmCancelResponse> {
        let mut state = self.state.lock().unwrap();
        state.swarm.cancel_requests.push(request.clone());
        let swarm = state
            .swarm
            .swarms
            .iter_mut()
            .find(|s| s.swarm_id == request.swarm_id)
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found"))?;
        swarm.status = SwarmStatus::Cancelled;
        swarm.closed_at = Some(99);
        Ok(SwarmCancelResponse {
            swarm: swarm.clone(),
        })
    }

    pub(super) fn mock_resume_swarm(
        &self,
        request: SwarmResumeRequest,
    ) -> TalosResult<SwarmResumeResponse> {
        let mut state = self.state.lock().unwrap();
        state.swarm.resume_requests.push(request.clone());
        let idx = state
            .swarm
            .swarms
            .iter()
            .position(|s| s.swarm_id == request.swarm_id)
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found"))?;
        let coordinator_session_id = state.swarm.swarms[idx].coordinator_session_id.clone();
        if state.swarm.swarms.iter().any(|s| {
            s.coordinator_session_id == coordinator_session_id
                && s.swarm_id != request.swarm_id
                && s.status.is_active_or_pending()
        }) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session already has another active or pending swarm.",
            ));
        }
        let next_seq = state.swarm.swarms[idx].latest_seq + 1;
        let next_status = match state.swarm.swarms[idx].status {
            SwarmStatus::Active => SwarmStatus::Active,
            SwarmStatus::PendingConfirmation => SwarmStatus::PendingConfirmation,
            SwarmStatus::Completed | SwarmStatus::Failed | SwarmStatus::Cancelled => {
                if state.swarm.swarms[idx].plan_confirmed {
                    SwarmStatus::Active
                } else {
                    SwarmStatus::PendingConfirmation
                }
            }
        };
        let objective = request.objective.clone();
        {
            let swarm = &mut state.swarm.swarms[idx];
            swarm.status = next_status;
            swarm.objective = objective.clone();
            if let Some(title) = request.title.filter(|t| !t.trim().is_empty()) {
                swarm.title = title;
            }
            if let Some(max_conc) = request.max_concurrency {
                swarm.max_concurrency = max_conc.max(1);
            }
            if let Some(budget) = request.budget {
                swarm.budget = Some(budget);
            }
            swarm.closed_at = None;
            swarm.latest_seq = next_seq;
        }
        let updated = state.swarm.swarms[idx].clone();
        state.swarm.board_posts.push(SwarmBoardPost {
            swarm_id: updated.swarm_id.clone(),
            seq: next_seq,
            sender: "coordinator".into(),
            recipients: vec![],
            kind: talos_sdk::SwarmBoardPostKind::Update,
            outcome: None,
            reply_to_seq: None,
            body: format!("New turn objective: {objective}"),
            evidence: None,
            created_at: 100 + next_seq as i64,
        });
        let standing_members = state
            .swarm
            .members
            .iter()
            .filter(|m| {
                m.swarm_id == updated.swarm_id
                    && m.activity_state != SwarmMemberActivityState::Removed
            })
            .map(|m| m.member_name.clone())
            .collect();
        Ok(SwarmResumeResponse {
            swarm: updated,
            resumed_seq: next_seq,
            standing_members,
        })
    }
}

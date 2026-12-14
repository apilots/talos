//! Member direct messaging, model switching, and swarm cancellation.

use talos_agent_api::ActiveTurnState;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_store::swarm::{
    AppendBoardPostParams, MemberStateUpdate, SwarmMemberRecord, SwarmRecord,
};
use talos_types::{
    AgentUserContent, AgentUserInput, ModelSelection, SessionConfigOverridePolicy, SessionPatch,
    StartTurnRequest, SwarmBoardPostKind, SwarmCancelRequest, SwarmCancelResponse,
    SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberModelRequest, SwarmMemberModelResponse,
    SwarmMessageMemberRequest, SwarmMessageMemberResponse, SwarmStatus,
};

use super::templates::lookup_member_name;
use super::SwarmService;
use crate::Actor;

pub(super) fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

pub(super) fn build_turn_request(session_id: String, prompt: String) -> StartTurnRequest {
    StartTurnRequest {
        agent_id: None,
        git_placement: None,
        node_id: None,
        session_id,
        input: AgentUserInput {
            content: vec![AgentUserContent::Text { text: prompt }],
        },
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: None,
        client_request_id: None,
    }
}

impl SwarmService {
    pub(crate) async fn message_member(
        &self,
        actor: &Actor,
        request: SwarmMessageMemberRequest,
    ) -> TalosResult<SwarmMessageMemberResponse> {
        self.ensure_executes()?;
        if request.message.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Direct member message must not be empty.",
            ));
        }
        let (swarm, _) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
        if swarm.status != SwarmStatus::Active || !swarm.plan_confirmed {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Swarm must be active before messaging a member.",
            ));
        }
        let member_name = lookup_member_name(&request.member_name);
        let member = self
            .store
            .get_member(&swarm.swarm_id, &member_name)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    format!("Swarm member '{member_name}' was not found."),
                )
            })?;
        if member.activity_state == SwarmMemberActivityState::Removed {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("Swarm member '{member_name}' has been removed."),
            ));
        }
        let child_session = self
            .access
            .load_swarm_member_session(actor, &member.session_id, &self.store)
            .await?;
        if let Some(active) = self.turns.refresh_active_turn(&child_session).await? {
            if active.state != ActiveTurnState::Running || active.cancellation_requested {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Swarm member '{member_name}' is waiting for user approval or stopping."
                    ),
                ));
            }
            let turn_id = active.identity.turn_id;
            self.turns
                .submit_subagent_message(
                    child_session.clone(),
                    turn_id.clone(),
                    child_session.agent_id,
                    request.message,
                )
                .await?;
            return Ok(SwarmMessageMemberResponse {
                swarm_id: swarm.swarm_id,
                member_name,
                session_id: child_session.id,
                turn_id: Some(turn_id),
                accepted: true,
            });
        }
        let prev_state = member.activity_state;
        let prev_reason = member.pause_reason.clone();
        self.store
            .update_member_state(MemberStateUpdate {
                swarm_id: swarm.swarm_id.clone(),
                member_name: member_name.clone(),
                activity_state: SwarmMemberActivityState::Working,
                pause_reason: None,
                pending_turn_id: None,
                pending_action_id: None,
                removed_at: None,
            })
            .await?;
        let started = match self
            .submit_swarm_session_turn(&child_session, request.message)
            .await
        {
            Ok(started) => started,
            Err(err) => {
                let _ = self
                    .store
                    .update_member_state(MemberStateUpdate {
                        swarm_id: swarm.swarm_id,
                        member_name,
                        activity_state: prev_state,
                        pause_reason: prev_reason,
                        pending_turn_id: None,
                        pending_action_id: None,
                        removed_at: None,
                    })
                    .await;
                return Err(err);
            }
        };
        self.resume_pending
            .lock()
            .expect("swarm resume lock")
            .remove(&(swarm.swarm_id.clone(), member_name.clone()));
        self.wake();
        Ok(SwarmMessageMemberResponse {
            swarm_id: swarm.swarm_id,
            member_name,
            session_id: child_session.id,
            turn_id: Some(started.turn_id),
            accepted: true,
        })
    }

    pub(crate) async fn switch_member_model(
        &self,
        actor: &Actor,
        request: SwarmMemberModelRequest,
    ) -> TalosResult<SwarmMemberModelResponse> {
        let (swarm, _) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
        let member_name = lookup_member_name(&request.member_name);
        let member = self
            .store
            .get_member(&swarm.swarm_id, &member_name)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    format!("Swarm member '{member_name}' was not found."),
                )
            })?;
        let child_session = self
            .access
            .load_swarm_member_session(actor, &member.session_id, &self.store)
            .await?;
        let updated = self
            .switch_member_model_inner(&swarm, member, child_session, request.model_selection)
            .await?;
        Ok(SwarmMemberModelResponse { member: updated })
    }

    pub(super) async fn switch_member_model_inner(
        &self,
        swarm: &SwarmRecord,
        member: SwarmMemberRecord,
        child_session: SessionRecord,
        model_selection: ModelSelection,
    ) -> TalosResult<SwarmMemberInfo> {
        if swarm.status.is_terminal() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot switch member model on a closed swarm.",
            ));
        }
        if member.activity_state == SwarmMemberActivityState::Removed {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("Swarm member '{}' has been removed.", member.member_name),
            ));
        }
        self.ensure_kernel_provider(&child_session, Some(&model_selection))
            .await?;
        if matches!(
            member.activity_state,
            SwarmMemberActivityState::Working | SwarmMemberActivityState::PausedApproval
        ) || self
            .turns
            .refresh_active_turn(&child_session)
            .await?
            .is_some()
        {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                format!(
                    "Swarm member '{}' has an active turn; wait or interrupt before switching models.",
                    member.member_name
                ),
            ));
        }
        let was_paused = matches!(
            member.activity_state,
            SwarmMemberActivityState::PausedQuota | SwarmMemberActivityState::PausedAuth
        );
        let patched = self
            .sessions
            .patch_session(
                child_session,
                SessionPatch {
                    conf: Some(SessionConfigOverridePolicy::single_model_selection_conf(
                        &model_selection,
                    )),
                    ..Default::default()
                },
            )
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::ResourceNotFound, "Member Session was not found.")
            })?;
        let record = if was_paused {
            let updated = self
                .store
                .update_member_state(MemberStateUpdate {
                    swarm_id: swarm.swarm_id.clone(),
                    member_name: member.member_name.clone(),
                    activity_state: SwarmMemberActivityState::Waiting,
                    pause_reason: None,
                    pending_turn_id: None,
                    pending_action_id: None,
                    removed_at: None,
                })
                .await?;
            if self.executes {
                self.resume_pending
                    .lock()
                    .expect("swarm resume lock")
                    .insert((swarm.swarm_id.clone(), member.member_name.clone()));
                self.wake();
            }
            updated
        } else {
            member
        };
        Ok(record.to_info(patched.conf.model_selection))
    }

    pub(crate) async fn cancel(
        &self,
        actor: &Actor,
        request: SwarmCancelRequest,
    ) -> TalosResult<SwarmCancelResponse> {
        let (swarm, coord_session) = self.load_authorized_swarm(actor, &request.swarm_id).await?;
        if swarm.status == SwarmStatus::Cancelled {
            return Ok(SwarmCancelResponse {
                swarm: swarm.to_summary(),
            });
        }
        if swarm.status.is_terminal() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Cannot cancel a swarm that has already completed.",
            ));
        }
        self.store
            .update_swarm_status(&swarm.swarm_id, SwarmStatus::Cancelled, Some(now_ts()))
            .await?;
        self.store
            .set_coordinator_wakeup(&swarm.swarm_id, false)
            .await?;
        self.interrupt_all_active_members(&swarm.swarm_id).await?;
        if let Some(active) = self.turns.refresh_active_turn(&coord_session).await? {
            self.interrupt_turn_checked(&coord_session, &active.identity.turn_id)
                .await?;
        }
        let reason = request
            .reason
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| {
                "Swarm cancelled; session history, board, and worktrees preserved.".into()
            });
        self.store
            .append_board_post(AppendBoardPostParams {
                swarm_id: swarm.swarm_id.clone(),
                sender: "coordinator".into(),
                recipients: vec!["@all".into()],
                kind: SwarmBoardPostKind::Cancel,
                outcome: None,
                reply_to_seq: None,
                body: reason.clone(),
                evidence: None,
                created_at: now_ts(),
                wake_coordinator: false,
            })
            .await?;
        let latest = self
            .store
            .get_swarm(&swarm.swarm_id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found."))?;
        self.publish_swarm_card(&latest, None, Some(reason)).await?;
        Ok(SwarmCancelResponse {
            swarm: latest.to_summary(),
        })
    }
}

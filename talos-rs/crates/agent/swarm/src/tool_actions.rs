//! Trusted `SwarmToolRequest` authorization and `SwarmAction` dispatch.

use crate::ports::SwarmSession as SessionRecord;
use talos_agent_api::ActiveTurnState;
use talos_agent_store::swarm::{SwarmMemberRecord, SwarmRecord};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    SwarmAction, SwarmControlResult, SwarmManagementAction, SwarmMemberActivityState, SwarmStatus,
    SwarmToolRequest,
};

use super::add_action::{AddMemberArgs, PlanPreviewArgs};
use super::templates::lookup_member_name;
use super::SwarmService;

pub(super) enum SwarmCaller {
    Coordinator {
        swarm: SwarmRecord,
        #[allow(dead_code)]
        session: SessionRecord,
    },
    Member {
        swarm: SwarmRecord,
        member: Box<SwarmMemberRecord>,
        #[allow(dead_code)]
        session: SessionRecord,
    },
}

impl SwarmService {
    pub async fn execute_tool(&self, request: SwarmToolRequest) -> TalosResult<SwarmControlResult> {
        let caller_ctx = self.authorize_tool_caller(&request).await?;
        match request.action {
            SwarmAction::Management(action) => {
                let (swarm, session) = Self::require_coordinator(caller_ctx)?;
                match action {
                    SwarmManagementAction::PlanPreview {
                        objective,
                        success_criteria,
                        members,
                        max_concurrency,
                        budget,
                        cost_warning,
                        rationale,
                    } => {
                        self.handle_plan_preview(
                            &swarm,
                            &session,
                            &request.caller,
                            PlanPreviewArgs {
                                objective,
                                success_criteria,
                                members,
                                max_concurrency,
                                budget,
                                cost_warning,
                                rationale,
                            },
                        )
                        .await
                    }
                    SwarmManagementAction::Add {
                        name,
                        count,
                        role,
                        model_selection,
                        workspace_mode,
                        owned_paths,
                        exclusions,
                        dependencies,
                        dod,
                        checks,
                        brief,
                    } => {
                        self.handle_add_members(
                            &swarm,
                            &session,
                            &request.caller,
                            AddMemberArgs {
                                name,
                                count,
                                role,
                                model_selection,
                                workspace_mode,
                                owned_paths,
                                exclusions,
                                dependencies,
                                dod,
                                checks,
                                brief,
                            },
                        )
                        .await
                    }
                    SwarmManagementAction::Status {} => {
                        let (members, pending_approval_count) =
                            self.load_member_infos(&swarm.swarm_id).await?;
                        Ok(SwarmControlResult::Status {
                            swarm: swarm.to_summary(),
                            members,
                            pending_approval_count,
                        })
                    }
                    SwarmManagementAction::Model {
                        member_name,
                        model_selection,
                    } => {
                        Self::require_active_swarm(&swarm)?;
                        let name = lookup_member_name(&member_name);
                        let member = self.load_required_member(&swarm.swarm_id, &name).await?;
                        let child = self.load_required_session(&member.session_id).await?;
                        let updated = self
                            .switch_member_model_inner(&swarm, member, child, model_selection)
                            .await?;
                        Ok(SwarmControlResult::Model { member: updated })
                    }
                    SwarmManagementAction::Land {
                        member_name,
                        commit_message,
                    } => {
                        self.handle_land_action(&swarm, &session, &member_name, commit_message)
                            .await
                    }
                    SwarmManagementAction::Kill {
                        member_name,
                        force_discard,
                    } => {
                        Self::require_active_swarm(&swarm)?;
                        self.handle_kill_action(&swarm, &session, &member_name, force_discard)
                            .await
                    }
                    SwarmManagementAction::Complete {
                        summary,
                        failed,
                        failed_checks,
                        skipped_checks,
                        open_blockers,
                        evidence,
                    } => {
                        self.handle_complete_action(
                            &swarm,
                            &request.caller.turn_id,
                            summary,
                            failed,
                            failed_checks,
                            skipped_checks,
                            open_blockers,
                            evidence,
                        )
                        .await
                    }
                }
            }
            SwarmAction::BoardPost(args) => self.handle_board_post(caller_ctx, args).await,
            SwarmAction::BoardRead(args) => self.handle_board_read(caller_ctx, args).await,
        }
    }

    async fn authorize_tool_caller(&self, request: &SwarmToolRequest) -> TalosResult<SwarmCaller> {
        let caller = &request.caller;
        if request.call_id.trim().is_empty()
            || caller.session_id.trim().is_empty()
            || caller.turn_id.trim().is_empty()
            || caller.agent_id.trim().is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Trusted tool call_id, session_id, turn_id, and agent_id are required.",
            ));
        }
        let session = self.load_required_session(&caller.session_id).await?;
        if session.agent_id != caller.agent_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Caller agent does not match session owner.",
            ));
        }
        let active = self
            .turns
            .refresh_active_turn(&session)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Caller session does not have an active turn.",
                )
            })?;
        if active.turn_id != caller.turn_id
            || active.state != ActiveTurnState::Running
            || active.cancellation_requested
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Caller turn is not the active running turn for this session.",
            ));
        }
        // Provider compatibility is enforced once at `start`/`plan_preview`/`add`/`model`, not per call.
        if let Some(member) = self.store.get_member_by_session(&session.id).await? {
            if member.activity_state == SwarmMemberActivityState::Removed {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Removed swarm members cannot invoke swarm tools.",
                ));
            }
            let swarm = self
                .store
                .get_swarm(&member.swarm_id)
                .await?
                .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Swarm not found."))?;
            return Ok(SwarmCaller::Member {
                swarm,
                member: Box::new(member),
                session,
            });
        }
        let swarm = self
            .store
            .get_active_or_pending_for_session(&session.id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "No active or pending swarm is bound to this session.",
                )
            })?;
        Ok(SwarmCaller::Coordinator { swarm, session })
    }

    fn require_coordinator(caller: SwarmCaller) -> TalosResult<(SwarmRecord, SessionRecord)> {
        match caller {
            SwarmCaller::Coordinator { swarm, session } => Ok((swarm, session)),
            SwarmCaller::Member { .. } => Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Only the Swarm Coordinator may perform this management action.",
            )),
        }
    }

    pub(super) fn caller_swarm(caller: &SwarmCaller) -> &SwarmRecord {
        match caller {
            SwarmCaller::Coordinator { swarm, .. } | SwarmCaller::Member { swarm, .. } => swarm,
        }
    }

    pub(super) fn require_active_swarm(swarm: &SwarmRecord) -> TalosResult<()> {
        if swarm.status == SwarmStatus::Active && swarm.cancel_reason.is_none() {
            Ok(())
        } else {
            Err(TalosError::new(
                ErrorCode::Conflict,
                "Swarm must be confirmed and active for this operation.",
            ))
        }
    }

    pub(super) async fn load_required_member(
        &self,
        swarm_id: &str,
        member_name: &str,
    ) -> TalosResult<SwarmMemberRecord> {
        self.store
            .get_member(swarm_id, member_name)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    format!("Swarm member '{member_name}' was not found."),
                )
            })
    }

    pub(super) async fn load_required_session(
        &self,
        session_id: &str,
    ) -> TalosResult<SessionRecord> {
        let session = self
            .sessions
            .load_record(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    format!("Session '{session_id}' was not found."),
                )
            })?;
        self.ensure_local_worker(&session)?;
        Ok(session)
    }
}

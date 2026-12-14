//! Trusted `SwarmToolRequest` authorization and `Status`/`Model`/`Land`/`Kill`/`Complete`/Board dispatch.

use talos_agent_api::ActiveTurnState;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_store::swarm::{SwarmMemberRecord, SwarmRecord};
use talos_types::{
    SwarmAction, SwarmControlResult, SwarmMemberActivityState, SwarmStatus, SwarmToolRequest,
};

use super::add_action::{AddMemberArgs, PlanPreviewArgs};
use super::templates::lookup_member_name;
use super::SwarmService;

pub(super) enum SwarmCaller {
    Coordinator {
        swarm: SwarmRecord,
        session: SessionRecord,
    },
    Member {
        swarm: SwarmRecord,
        member: Box<SwarmMemberRecord>,
        session: SessionRecord,
    },
}

impl SwarmService {
    pub(crate) async fn execute_tool(
        &self,
        request: SwarmToolRequest,
    ) -> TalosResult<SwarmControlResult> {
        self.ensure_executes()?;
        let caller_ctx = self.authorize_tool_caller(&request).await?;
        match request.action {
            SwarmAction::PlanPreview {
                objective,
                success_criteria,
                members,
                max_concurrency,
                budget,
                cost_warning,
                rationale,
            } => {
                let (swarm, session) = Self::require_coordinator(caller_ctx)?;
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
            SwarmAction::Add {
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
                let (swarm, session) = Self::require_coordinator(caller_ctx)?;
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
            SwarmAction::Status {} => {
                let swarm = Self::caller_swarm(&caller_ctx);
                let (members, pending_approval_count) =
                    self.load_member_infos(&swarm.swarm_id).await?;
                Ok(SwarmControlResult::Status {
                    swarm: swarm.to_summary(),
                    members,
                    pending_approval_count,
                })
            }
            SwarmAction::Model {
                member_name,
                model_selection,
            } => {
                let (swarm, _) = Self::require_coordinator(caller_ctx)?;
                Self::require_active_swarm(&swarm)?;
                let name = lookup_member_name(&member_name);
                let member = self.load_required_member(&swarm.swarm_id, &name).await?;
                let child = self.load_required_session(&member.session_id).await?;
                let updated = self
                    .switch_member_model_inner(&swarm, member, child, model_selection)
                    .await?;
                Ok(SwarmControlResult::Model { member: updated })
            }
            SwarmAction::Land {
                member_name,
                commit_message,
            } => {
                self.handle_land_action(caller_ctx, &member_name, commit_message)
                    .await
            }
            SwarmAction::Kill {
                member_name,
                force_discard,
            } => {
                let (swarm, coord_session) = Self::require_coordinator(caller_ctx)?;
                Self::require_active_swarm(&swarm)?;
                self.handle_kill_action(&swarm, &coord_session, &member_name, force_discard)
                    .await
            }
            SwarmAction::Complete {
                summary,
                failed,
                failed_checks,
                skipped_checks,
                open_blockers,
                evidence,
            } => {
                let (swarm, _) = Self::require_coordinator(caller_ctx)?;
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
            SwarmAction::BoardPost {
                recipients,
                kind,
                outcome,
                reply_to_seq,
                body,
                evidence,
            } => {
                self.handle_board_post(
                    caller_ctx,
                    recipients,
                    kind,
                    outcome,
                    reply_to_seq,
                    body,
                    evidence,
                )
                .await
            }
            SwarmAction::BoardRead {
                after_seq,
                before_seq,
                limit,
                sender,
                recipient,
            } => {
                self.handle_board_read(caller_ctx, after_seq, before_seq, limit, sender, recipient)
                    .await
            }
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
        if active.identity.turn_id != caller.turn_id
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
        if swarm.status == SwarmStatus::Active && swarm.plan_confirmed {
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
        self.sessions.load_record(session_id).await?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                format!("Session '{session_id}' was not found."),
            )
        })
    }
}

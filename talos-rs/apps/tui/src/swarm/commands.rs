//! Execution of `/swarm` subcommands against the Gateway client.

use std::sync::Arc;

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_sdk::{
    ModelRef, ModelSelection, SwarmBoardListRequest, SwarmCancelRequest, SwarmConfirmRequest,
    SwarmGetRequest, SwarmListRequest, SwarmMemberModelRequest, SwarmMessageMemberRequest,
    SwarmResumeRequest, SwarmStartRequest, SwarmStatus, SwarmSummary,
};

use crate::client::GatewayClient;
use crate::TuiApp;

use super::parser::{parse_swarm_command, split_first_token, SwarmSubcommand};
use super::render;

impl TuiApp {
    pub(crate) async fn handle_swarm_command(&mut self, args: &str) -> TalosResult<()> {
        let subcommand = match parse_swarm_command(args) {
            Ok(cmd) => cmd,
            Err(message) => {
                self.push_system_notice(message);
                return Ok(());
            }
        };
        if matches!(subcommand, SwarmSubcommand::Help) {
            self.push_system_notice(render::format_swarm_help());
            return Ok(());
        }
        let client = self
            .gateway_client
            .clone()
            .ok_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, "Gateway unavailable"))?;

        match subcommand {
            SwarmSubcommand::Help => unreachable!(),
            SwarmSubcommand::Start { objective } => {
                self.execute_swarm_start(client, objective).await
            }
            SwarmSubcommand::New { objective } => {
                self.execute_swarm_new_command(client, objective).await
            }
            SwarmSubcommand::Resume { raw_args } => {
                let (swarm_id, objective) = self
                    .resolve_optional_swarm_id_and_rest(&client, &raw_args)
                    .await?;
                let objective = objective.ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Usage: /swarm resume [swarm_id] <objective>",
                    )
                })?;
                self.execute_swarm_resume(client, swarm_id, objective).await
            }
            SwarmSubcommand::Confirm { swarm_id } => {
                let swarm_id = self.resolve_target_swarm_id(&client, swarm_id).await?;
                let res = client
                    .confirm_swarm(SwarmConfirmRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                    })
                    .await?;
                self.swarm_panel
                    .observe_swarm(&res.swarm.swarm_id, res.swarm.status);
                self.push_system_notice(render::format_confirm_result(&res.swarm));
                self.push_right_event(format!("swarm confirmed: {}", res.swarm.swarm_id));
                let prompt = format!(
                    "Swarm `{}` is confirmed and active.\n\
                     Act as Coordinator: spawn the planned specialists with `swarm` (`add`), \
                     coordinate their work via board posts, post a brief 1–2 line progress update in the main session \
                     at each milestone (workers spawned, handoff/landing, verification, completion), \
                     leave standing roles (`verifier`, `integrator`) in `waiting` (0 tokens) when completing a turn \
                     rather than `kill`ing them, and call `swarm` (`complete`) when all objectives and checks pass.",
                    res.swarm.swarm_id
                );
                self.kick_coordinator_if_idle(prompt).await
            }
            SwarmSubcommand::Status { swarm_id } => {
                let swarm_id = self.resolve_target_swarm_id(&client, swarm_id).await?;
                let res = client
                    .get_swarm(SwarmGetRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                    })
                    .await?;
                self.swarm_panel
                    .observe_swarm(&res.swarm.swarm_id, res.swarm.status);
                self.push_system_notice(render::format_swarm_status(&res));
                self.push_right_event(format!("swarm status loaded: {}", res.swarm.swarm_id));
                Ok(())
            }
            SwarmSubcommand::Board { swarm_id, filter } => {
                let swarm_id = self.resolve_target_swarm_id(&client, swarm_id).await?;
                let res = client
                    .list_swarm_board(SwarmBoardListRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                        after_seq: filter.after_seq,
                        before_seq: filter.before_seq,
                        limit: filter.limit,
                        sender: filter.sender.clone(),
                        recipient: filter.recipient.clone(),
                    })
                    .await?;
                self.push_system_notice(render::format_swarm_board(&res, &filter));
                self.push_right_event(format!(
                    "swarm board loaded: {} ({} posts)",
                    res.swarm_id,
                    res.posts.len()
                ));
                Ok(())
            }
            SwarmSubcommand::MessageMember {
                member_name,
                message,
            } => {
                let swarm_id = self.resolve_target_swarm_id(&client, None).await?;
                let res = client
                    .message_swarm_member(SwarmMessageMemberRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                        member_name,
                        message,
                    })
                    .await?;
                self.push_system_notice(render::format_member_message_result(&res));
                self.push_right_event(format!("swarm direct msg: @{}", res.member_name));
                Ok(())
            }
            SwarmSubcommand::SwitchMemberModel {
                member_name,
                provider,
                model_id,
            } => {
                let swarm_id = self.resolve_target_swarm_id(&client, None).await?;
                let model_selection = self.resolve_swarm_model_selection(&provider, &model_id);
                let res = client
                    .switch_swarm_member_model(SwarmMemberModelRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                        member_name,
                        model_selection,
                    })
                    .await?;
                self.push_system_notice(render::format_member_model_result(&res));
                self.push_right_event(format!("swarm model updated: @{}", res.member.member_name));
                Ok(())
            }
            SwarmSubcommand::Cancel { raw_args } => {
                let (swarm_id, reason) = self
                    .resolve_optional_swarm_id_and_rest(&client, &raw_args)
                    .await?;
                let res = client
                    .cancel_swarm(SwarmCancelRequest {
                        coordinator_session_id: self.require_swarm_session_id()?,
                        swarm_id,
                        reason: reason.clone(),
                    })
                    .await?;
                self.swarm_panel
                    .observe_swarm(&res.swarm.swarm_id, res.swarm.status);
                self.push_system_notice(render::format_cancel_result(
                    &res.swarm,
                    reason.as_deref(),
                ));
                self.push_right_event(format!("swarm cancelled: {}", res.swarm.swarm_id));
                Ok(())
            }
        }
    }

    async fn execute_swarm_start(
        &mut self,
        client: Arc<dyn GatewayClient>,
        objective: String,
    ) -> TalosResult<()> {
        let session_id = self.require_swarm_session_id()?;
        let listed = client
            .list_session_swarms(SwarmListRequest {
                coordinator_session_id: session_id.clone(),
            })
            .await?;
        if let Some(latest) = pick_preferred_swarm(&listed.swarms) {
            if matches!(
                latest.status,
                SwarmStatus::Active
                    | SwarmStatus::Completed
                    | SwarmStatus::Failed
                    | SwarmStatus::Cancelled
            ) {
                return self
                    .execute_swarm_resume(client, latest.swarm_id.clone(), objective)
                    .await;
            }
        }
        self.execute_swarm_new(client, session_id, objective).await
    }

    async fn execute_swarm_new_command(
        &mut self,
        client: Arc<dyn GatewayClient>,
        objective: String,
    ) -> TalosResult<()> {
        let session_id = self.require_swarm_session_id()?;
        self.execute_swarm_new(client, session_id, objective).await
    }

    fn require_swarm_session_id(&self) -> TalosResult<String> {
        self.session_id.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "No active session available for /swarm. Start or open a session first.",
            )
        })
    }

    async fn execute_swarm_new(
        &mut self,
        client: Arc<dyn GatewayClient>,
        session_id: String,
        objective: String,
    ) -> TalosResult<()> {
        let res = client
            .start_swarm(SwarmStartRequest {
                coordinator_session_id: session_id,
                client_request_id: format!("tui-swarm-{}", uuid::Uuid::new_v4().simple()),
                title: None,
                objective: objective.clone(),
                max_concurrency: None,
                budget: None,
            })
            .await?;
        self.swarm_panel
            .observe_swarm(&res.swarm.swarm_id, res.swarm.status);
        self.push_system_notice(render::format_start_guidance(&res.swarm));
        self.push_right_event(format!("swarm started: {}", res.swarm.swarm_id));
        let prompt = pending_confirmation_prompt(&res.swarm.swarm_id, &objective);
        self.kick_coordinator_if_idle(prompt).await
    }

    async fn execute_swarm_resume(
        &mut self,
        client: Arc<dyn GatewayClient>,
        swarm_id: String,
        objective: String,
    ) -> TalosResult<()> {
        let res = client
            .resume_swarm(SwarmResumeRequest {
                coordinator_session_id: self.require_swarm_session_id()?,
                swarm_id,
                title: None,
                objective: objective.clone(),
                max_concurrency: None,
                budget: None,
            })
            .await?;
        self.swarm_panel
            .observe_swarm(&res.swarm.swarm_id, res.swarm.status);
        self.push_system_notice(render::format_resume_result(&res));
        self.push_right_event(format!(
            "swarm resumed: {} (#{})",
            res.swarm.swarm_id, res.resumed_seq
        ));

        let prompt = if res.swarm.status == SwarmStatus::PendingConfirmation {
            pending_confirmation_prompt(&res.swarm.swarm_id, &objective)
        } else {
            let team = if res.standing_members.is_empty() {
                "no standing members yet".to_string()
            } else {
                res.standing_members
                    .iter()
                    .map(|m| format!("@{m}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!(
                "Swarm `{}` resumed on existing board (#{}) for new turn objective: {}\n\
                 Standing team (asleep until you @mention them): {}.\n\
                 Act as Coordinator: read the board if needed, reuse standing members via `boardPost` (@member) \
                 or `add` new specialists as needed, post a brief 1–2 line progress update in the main session \
                 at each milestone (workers spawned, handoff/landing, verification, completion), leave standing roles \
                 (`verifier`, `integrator`) in `waiting` (0 tokens) rather than `kill`ing them, and call `complete` when this turn's objective is done.",
                res.swarm.swarm_id, res.resumed_seq, objective, team
            )
        };
        self.kick_coordinator_if_idle(prompt).await
    }

    async fn kick_coordinator_if_idle(&mut self, prompt: String) -> TalosResult<()> {
        if !self.in_flight && !self.close_in_progress {
            let _ = self
                .send_user_message_with_skills(prompt, Vec::new(), Vec::new())
                .await?;
        }
        Ok(())
    }

    async fn resolve_target_swarm_id(
        &mut self,
        client: &Arc<dyn GatewayClient>,
        explicit: Option<String>,
    ) -> TalosResult<String> {
        if let Some(id) = explicit {
            return Ok(id);
        }
        if let Some(session_id) = self.session_id.clone() {
            let listed = client
                .list_session_swarms(SwarmListRequest {
                    coordinator_session_id: session_id,
                })
                .await?;
            if let Some(selected) = pick_preferred_swarm(&listed.swarms) {
                self.swarm_panel
                    .observe_swarm(&selected.swarm_id, selected.status);
                return Ok(selected.swarm_id.clone());
            }
        }
        self.swarm_panel
            .active_swarm_id
            .clone()
            .ok_or_else(no_session_swarm_error)
    }

    async fn resolve_optional_swarm_id_and_rest(
        &mut self,
        client: &Arc<dyn GatewayClient>,
        raw_args: &str,
    ) -> TalosResult<(String, Option<String>)> {
        let trimmed = raw_args.trim();
        if trimmed.is_empty() {
            return Ok((self.resolve_target_swarm_id(client, None).await?, None));
        }
        let (first, rest) = split_first_token(trimmed);
        let rest_opt = (!rest.trim().is_empty()).then(|| rest.trim().to_string());
        let is_known_id = self.swarm_panel.active_swarm_id.as_deref() == Some(first)
            || first.starts_with("swarm_")
            || first.starts_with("swarm-");
        if is_known_id {
            return Ok((first.to_string(), rest_opt));
        }
        if let Some(session_id) = self.session_id.clone() {
            let listed = client
                .list_session_swarms(SwarmListRequest {
                    coordinator_session_id: session_id,
                })
                .await?;
            if listed.swarms.iter().any(|s| s.swarm_id == first) {
                return Ok((first.to_string(), rest_opt));
            }
            if let Some(selected) = pick_preferred_swarm(&listed.swarms) {
                self.swarm_panel
                    .observe_swarm(&selected.swarm_id, selected.status);
                return Ok((selected.swarm_id.clone(), Some(trimmed.to_string())));
            }
        }
        let fallback_id = self
            .swarm_panel
            .active_swarm_id
            .clone()
            .ok_or_else(no_session_swarm_error)?;
        Ok((fallback_id, Some(trimmed.to_string())))
    }

    fn resolve_swarm_model_selection(&self, provider: &str, model_id: &str) -> ModelSelection {
        let key = format!("{provider}:{model_id}");
        crate::model_selection::selection_for_key(&self.available_model_info, &key, None)
            .unwrap_or_else(|| {
                ModelSelection::without_reasoning(ModelRef {
                    provider: provider.to_string(),
                    id: model_id.to_string(),
                })
            })
    }
}

fn pending_confirmation_prompt(swarm_id: &str, objective: &str) -> String {
    format!(
        "Swarm `{swarm_id}` is pending confirmation for objective: {objective}\n\
         Act as Coordinator: call `swarm` with `planPreview` to propose success criteria, \
         member split (owned_paths, exclusions, workspace_mode), max_concurrency, and cost warning \
         (or explain if tightly coupled), then wait for `/swarm confirm {swarm_id}` before adding members."
    )
}

fn no_session_swarm_error() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "No swarm found for this session. Start one with /swarm <objective>.",
    )
}

fn pick_preferred_swarm(swarms: &[SwarmSummary]) -> Option<&SwarmSummary> {
    swarms
        .iter()
        .find(|s| s.status.is_active_or_pending())
        .or_else(|| swarms.iter().rev().max_by_key(|s| s.created_at))
}

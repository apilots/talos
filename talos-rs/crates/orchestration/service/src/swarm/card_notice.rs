//! Provider/admission guards, roster projection, and `SwarmCard` timeline notices.

use talos_agent_api::{AgentSystemNotice, AgentTurnRef, SystemNoticeContent, TimelineSystemNotice};
use talos_agent_store::swarm::{SwarmMemberRecord, SwarmRecord};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{
    ModelSelection, SwarmCardNotice, SwarmMemberActivityState, SwarmMemberInfo, SwarmStatus,
    TalosTimelineNoticeLevel,
};
use uuid::Uuid;

use super::member_ops::now_ts;
use super::SwarmService;
use crate::Actor;

pub(super) const MAX_AGENT_TREE_NODES: usize = 128;

impl SwarmService {
    pub(super) async fn ensure_kernel_provider(
        &self,
        session: &SessionRecord,
        requested_model: Option<&ModelSelection>,
    ) -> TalosResult<()> {
        let non_kernel = || {
            TalosError::new(
                ErrorCode::ProviderUnavailable,
                "Swarm requires the built-in Kernel provider.",
            )
        };
        if requested_model.is_some_and(|m| m.agent_options.is_some())
            || session
                .conf
                .model_selection
                .as_ref()
                .is_some_and(|m| m.agent_options.is_some())
        {
            return Err(non_kernel());
        }
        let env = self
            .coordinator
            .worker_environment(&session.execution_node_id, &session.user_id)
            .await?;
        let ctx = agent_protocol::WorkerEnvironmentContext {
            user_id: session.user_id.clone(),
            username: None,
            workspace_id: Some(session.workspace_id.clone()),
        };
        match env
            .read_agent_definition(
                ctx.clone(),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: session.agent_id.clone(),
                },
            )
            .await
        {
            Ok(def)
                if def.provider_kind != talos_types::AgentProviderKind::Kernel
                    || !def.provider_available =>
            {
                return Err(non_kernel());
            }
            Ok(_) => {}
            Err(err)
                if err.is_code(ErrorCode::ServiceUnavailable)
                    || err.is_code(ErrorCode::ResourceNotFound) =>
            {
                let catalog = env
                    .list_models(
                        ctx,
                        agent_protocol::ModelListParams {
                            agent_id: Some(session.agent_id.clone()),
                            provider_kind: None,
                        },
                    )
                    .await?;
                if catalog.default_model_selection.agent_options.is_some() {
                    return Err(non_kernel());
                }
            }
            Err(err) => return Err(err),
        }
        Ok(())
    }

    pub(super) async fn ensure_tree_node_capacity(
        &self,
        coordinator_session_id: &str,
        adding: usize,
    ) -> TalosResult<()> {
        let existing = self
            .sessions
            .list_subagent_tree_records(
                coordinator_session_id.to_owned(),
                Some(MAX_AGENT_TREE_NODES + 1),
            )
            .await?
            .len();
        if existing.saturating_add(adding) > MAX_AGENT_TREE_NODES {
            return Err(TalosError::new(
                ErrorCode::SessionBudgetExceeded,
                format!("Agent tree cannot exceed {MAX_AGENT_TREE_NODES} child sessions."),
            ));
        }
        Ok(())
    }

    pub(super) async fn is_swarm_budget_exceeded(
        &self,
        swarm: &SwarmRecord,
        now: i64,
    ) -> TalosResult<bool> {
        let Some(budget) = &swarm.budget else {
            return Ok(false);
        };
        if let Some(max_secs) = budget.max_duration_seconds {
            if u64::try_from(now.saturating_sub(swarm.created_at)).unwrap_or(0) > max_secs {
                return Ok(true);
            }
        }
        if let Some(max_tokens) = budget.max_total_tokens {
            let mut used = self
                .sessions
                .load_record(&swarm.coordinator_session_id)
                .await?
                .map_or(0u64, |s| {
                    u64::from(
                        s.usage
                            .tokens
                            .total_tokens
                            .saturating_sub(swarm.coordinator_token_baseline),
                    )
                });
            for member in self.store.list_members(&swarm.swarm_id).await? {
                if let Some(rec) = self.sessions.load_record(&member.session_id).await? {
                    used = used.saturating_add(u64::from(rec.usage.tokens.total_tokens));
                }
            }
            if used > max_tokens {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn load_authorized_swarm(
        &self,
        actor: &Actor,
        coordinator_session_id: &str,
        swarm_id: &str,
    ) -> TalosResult<(SwarmRecord, SessionRecord)> {
        let session = self
            .access
            .load_session(actor, coordinator_session_id)
            .await?;
        let swarm = self
            .store
            .get_swarm_for_coordinator(swarm_id, &session.id, &session.user_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Swarm was not found for this coordinator session.",
                )
            })?;
        Ok((swarm, session))
    }

    pub(super) async fn load_member_infos(
        &self,
        swarm_id: &str,
    ) -> TalosResult<(Vec<SwarmMemberInfo>, u32)> {
        let records = self.store.list_members(swarm_id).await?;
        let mut infos = Vec::with_capacity(records.len());
        let mut pending_approval_count = 0u32;
        for record in records {
            if record.activity_state == SwarmMemberActivityState::PausedApproval {
                pending_approval_count = pending_approval_count.saturating_add(1);
            }
            infos.push(self.member_to_info(&record).await?);
        }
        Ok((infos, pending_approval_count))
    }

    pub(super) async fn member_to_info(
        &self,
        member: &SwarmMemberRecord,
    ) -> TalosResult<SwarmMemberInfo> {
        let model = self
            .sessions
            .load_record(&member.session_id)
            .await?
            .and_then(|s| s.conf.model_selection);
        Ok(member.to_info(model))
    }

    pub(super) async fn publish_swarm_card(
        &self,
        swarm: &SwarmRecord,
        turn_id_hint: Option<&str>,
        summary: Option<String>,
    ) -> TalosResult<()> {
        let members = self.store.list_members(&swarm.swarm_id).await?;
        let (mut total, mut working, mut waiting, mut approval) = (0u32, 0u32, 0u32, 0u32);
        for member in &members {
            if member.activity_state == SwarmMemberActivityState::Removed {
                continue;
            }
            total = total.saturating_add(1);
            match member.activity_state {
                SwarmMemberActivityState::Working => working = working.saturating_add(1),
                SwarmMemberActivityState::Waiting => waiting = waiting.saturating_add(1),
                SwarmMemberActivityState::PausedApproval => approval = approval.saturating_add(1),
                SwarmMemberActivityState::PausedQuota
                | SwarmMemberActivityState::PausedAuth
                | SwarmMemberActivityState::Removed => {}
            }
        }
        let turn_id = match turn_id_hint {
            Some(tid) => tid.to_owned(),
            None => match self
                .timeline
                .get_active_turn(&swarm.coordinator_session_id)
                .await?
            {
                Some(active) => active.identity.turn_id,
                None => format!("swarm_card_{}_{}", swarm.swarm_id, Uuid::now_v7().simple()),
            },
        };
        let level = match swarm.status {
            SwarmStatus::Failed => TalosTimelineNoticeLevel::Error,
            SwarmStatus::Cancelled => TalosTimelineNoticeLevel::Warning,
            SwarmStatus::PendingConfirmation | SwarmStatus::Active | SwarmStatus::Completed => {
                TalosTimelineNoticeLevel::Info
            }
        };
        let card = SwarmCardNotice {
            swarm_id: swarm.swarm_id.clone(),
            title: swarm.title.clone(),
            objective: swarm.objective.clone(),
            status: swarm.status,
            plan_confirmed: swarm.plan_confirmed,
            member_count: total,
            working_count: working,
            waiting_count: waiting,
            paused_approval_count: approval,
            latest_seq: swarm.latest_seq,
            summary,
        };
        self.timeline
            .publish_notice(TimelineSystemNotice {
                identity: AgentTurnRef::new(swarm.coordinator_session_id.clone(), turn_id),
                occurred_at: now_ts(),
                notice: AgentSystemNotice {
                    level,
                    content: SystemNoticeContent::SwarmCard(card),
                },
            })
            .await?;
        Ok(())
    }
}

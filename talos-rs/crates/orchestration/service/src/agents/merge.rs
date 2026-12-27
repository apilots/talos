//! Guard both execution trees until the merge receipt and definition cleanup are durable.
use crate::{Actor, TalosService};
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionReadParams,
    NodeEnvironment,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::agent::{MergeCommit, MergePlan};
use talos_types::*;

fn successor(spec: &AgentNewSuccessorSpec) -> AgentDefinitionCreateParams {
    AgentDefinitionCreateParams {
        agent_id: spec.agent_id.clone(),
        name: spec.name.clone(),
        enabled: spec.enabled,
        description: spec.description.clone(),
        provider_kind: spec.provider_kind,
    }
}

impl TalosService {
    pub(super) async fn recover_agent_merges(
        &self,
        environment: &dyn NodeEnvironment,
    ) -> TalosResult<()> {
        let catalog = self.agent_metadata_store()?;
        for pending in catalog.merge_cleanup().await? {
            let context = crate::access::environment_context(&Actor::auth_disabled());
            if let Some(spec) = pending.new_successor {
                environment
                    .prepare_successor(
                        context.clone(),
                        successor(&spec),
                        pending.target_session,
                        true,
                    )
                    .await?;
            }
            environment
                .delete_agent_definition(
                    context,
                    AgentDefinitionDeleteParams {
                        agent_id: pending.source.clone(),
                        expected_definition_revision: pending.source_revision,
                    },
                )
                .await?;
            catalog.finish_merge_cleanup(&pending.source).await?;
        }
        Ok(())
    }

    pub async fn merge_agent(
        &self,
        actor: &Actor,
        request: AgentMergeRequest,
    ) -> TalosResult<AgentMergeResponse> {
        let source = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &source.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_inventory, environment) = self
            .active_agent_environment(actor, &source.node_id)
            .await?;
        self.recover_agent_merges(environment.as_ref()).await?;
        let target = match (&request.successor_agent_id, &request.new_successor) {
            (Some(id), None) => id,
            (None, Some(spec)) => &spec.agent_id,
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Choose one successor.",
                ))
            }
        };
        talos_config::validate_agent_id(target)?;
        if let Some(receipt) = catalog
            .merge_receipt(&actor.user_id, &source.agent_id)
            .await?
        {
            if receipt.target_agent_id != *target {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent was merged into a different successor.",
                ));
            }
            return Ok(receipt);
        }
        let context = crate::access::environment_context(actor);
        let definition = environment
            .read_agent_definition(
                context.clone(),
                AgentDefinitionReadParams {
                    agent_id: source.agent_id.clone(),
                },
            )
            .await?;
        let next = if let Some(spec) = &request.new_successor {
            Self::validate_agent_avatar(environment.as_ref(), actor, &spec.avatar).await?;
            environment
                .prepare_successor(
                    context,
                    successor(spec),
                    uuid::Uuid::new_v4().to_string(),
                    false,
                )
                .await?
        } else {
            environment
                .read_agent_definition(
                    context,
                    AgentDefinitionReadParams {
                        agent_id: target.clone(),
                    },
                )
                .await?
        };
        let session = next.conversation_session_id.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                "The successor requires a fixed Primary.",
            )
        })?;
        let _mutation = match &self.session_automation {
            Some(automation) => Some(automation.write_lock().await),
            None => None,
        };
        let mut plan = catalog
            .plan_merge(&actor.user_id, &request, session)
            .await?;
        if definition.conversation_session_id.as_ref() != Some(&plan.source_session)
            || next.system
            || !next.enabled
            || !next.provider_available
        {
            plan.preview
                .conflicts
                .push("Agent definitions are unavailable or changed.".into());
        }
        let gate = self.turns.session_gate();
        let token = gate.next_operation_token();
        let mut reservations = Vec::with_capacity(plan.sessions.len());
        for id in &plan.sessions {
            match gate.reserve_maintenance_with_token(id, token, None) {
                Ok(guard) => reservations.push(guard),
                Err(error)
                    if error.is_code(ErrorCode::ActiveTurnRunning)
                        || error.is_code(ErrorCode::Conflict) =>
                {
                    plan.preview
                        .conflicts
                        .push("An affected Session is busy.".into());
                    break;
                }
                Err(error) => return Err(error),
            }
            if !self.turns.pending_inputs(id)?.is_empty() {
                plan.preview
                    .conflicts
                    .push("An affected Session has queued input.".into());
                break;
            }
        }
        if !request.confirm || !plan.preview.conflicts.is_empty() {
            return Ok(plan.preview);
        }
        crate::turns::session_gate::with_maintenance_token(token, async {
            let _guards = reservations;
            self.commit_agent_merge(actor, &request, plan, definition.definition_revision, next)
                .await?;
            self.recover_agent_merges(environment.as_ref()).await?;
            catalog
                .merge_receipt(&actor.user_id, &source.agent_id)
                .await?
                .ok_or_else(|| TalosError::internal("Missing committed Agent merge."))
        })
        .await
    }

    async fn commit_agent_merge(
        &self,
        actor: &Actor,
        request: &AgentMergeRequest,
        plan: MergePlan,
        source_revision: u64,
        next: AgentDefinitionInfo,
    ) -> TalosResult<()> {
        let catalog = self.agent_metadata_store()?;
        let target = AgentRef {
            node_id: LOCAL_COMPUTER_ID.into(),
            agent_id: next.agent_id.clone(),
        };
        let new_agent = request
            .new_successor
            .as_ref()
            .map(|spec| {
                super::facade::presentation(spec.avatar.clone(), spec.model_selection.clone(), 0)
                    .map(|presentation| {
                        (
                            agent_protocol::AgentDefinitionObservation::from(&next),
                            presentation,
                        )
                    })
            })
            .transpose()?;
        let primary = match self.sessions.load_record(&plan.target_session).await? {
            Some(record) => record,
            None => {
                let environment = self
                    .access
                    .local_environment(actor, LOCAL_COMPUTER_ID)
                    .await?;
                let workspace = environment
                    .workspace_info(crate::access::environment_context(actor))
                    .await?;
                let selection = match &new_agent {
                    Some((_, change)) => change.model_selection.clone(),
                    None => catalog
                        .read_agent_presentation(&next.agent_id, &actor.user_id)
                        .await?
                        .and_then(|value| value.model_selection),
                };
                // A staged successor uses its default Provider until the definition is published.
                let mut record = self
                    .sessions
                    .build_session_record(
                        crate::sessions::CreateSessionParams {
                            session_id: Some(plan.target_session.clone()),
                            user_id: actor.user_id.clone(),
                            source: talos_types::talos::SessionSource::system(),
                            provider_kind: next.provider_kind,
                            bound_agent_id: new_agent.is_none().then(|| next.agent_id.clone()),
                            workspace_id: workspace.workspace_id,
                            project_id: None,
                            current_directory: None,
                            conf: None,
                            model_selection: selection,
                        },
                        SessionTreeIdentity::Primary,
                        SessionKind::Primary,
                    )
                    .await?;
                record.bound_agent_id = Some(next.agent_id.clone());
                record
            }
        };
        if primary.provider_kind != next.provider_kind {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Successor Provider changed.",
            ));
        }
        let automation = if plan.preview.routine_count > 0 {
            self.automation()?;
            let context = agent_protocol::AgentContext {
                session: self
                    .sessions
                    .build_agent_session_context(&primary.binding())
                    .await?,
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                turn_id: String::new(),
                project_id: None,
                working_directory: None,
                environment: primary.environment.clone(),
                model: None,
                model_selection: primary
                    .conf
                    .model_selection
                    .clone()
                    .ok_or_else(|| TalosError::internal("Missing Primary model selection."))?,
                permission_mode: primary.conf.user_permission_mode,
            };
            Some((context, self.turns.merge_coordinator()?))
        } else {
            None
        };
        let source_id = plan.source_session.clone();
        let target_id = plan.target_session.clone();
        let claim = if new_agent.is_some() {
            Some(catalog.reserve_name(&target, &next.name).await?)
        } else {
            None
        };
        if let Err(error) = catalog
            .commit_merge(
                &actor.user_id,
                request,
                MergeCommit {
                    plan,
                    source_revision,
                    new_agent,
                    primary,
                    automation,
                },
            )
            .await
        {
            if claim == Some(talos_store::agent::AgentNameClaim::New) {
                catalog.release_name(&target, &next.name).await?;
            }
            return Err(error);
        }
        if let Some(automation) = &self.session_automation {
            for session in [&source_id, &target_id] {
                automation.forget_session_dispatch(session);
                automation.emit(session);
            }
        }
        Ok(())
    }
}

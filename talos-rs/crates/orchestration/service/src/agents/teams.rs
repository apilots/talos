//! Application orchestration for owner-scoped Agent Teams, Leader handoff, and Team moves.
use crate::{Actor, TalosService};
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionObservation,
    AgentDefinitionReadParams,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::agent::AgentTeamRecord;
use talos_types::*;

impl TalosService {
    async fn resolve_team_node(&self, actor: &Actor, node_id: Option<&str>) -> TalosResult<String> {
        let selected_node = self.selected_metadata_node(actor).await?;
        let target_node = match node_id {
            Some(node) => {
                let resolved = self.resolve_computer_metadata_node(actor, node).await?;
                if selected_node
                    .as_deref()
                    .is_some_and(|selected| selected != resolved)
                {
                    return Err(TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Computer was not found.",
                    ));
                }
                self.read_computer_with_metadata_node(actor, node).await?.0
            }
            None => selected_node.unwrap_or_else(|| LOCAL_COMPUTER_ID.to_owned()),
        };
        if target_node != LOCAL_COMPUTER_ID {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "An Agent catalog Computer is offline.",
            ));
        }
        self.ensure_agent_definition_management(actor, &target_node)
            .await?;
        Ok(target_node)
    }

    async fn public_team(&self, actor: &Actor, record: AgentTeamRecord) -> TalosResult<AgentTeam> {
        let alias = self.local_computer(actor).await?.node_id;
        let node_id =
            super::catalog::public_node_id(LOCAL_COMPUTER_ID, alias.as_deref()).to_owned();
        Ok(AgentTeam {
            team_id: record.team_id,
            node_id,
            name: record.name,
            is_default: record.is_default,
            created_at: record.created_at,
            updated_at: record.updated_at,
        })
    }

    pub async fn list_agent_teams(
        &self,
        actor: &Actor,
        request: AgentTeamListRequest,
    ) -> TalosResult<AgentTeamListResponse> {
        let _node = self
            .resolve_team_node(actor, request.node_id.as_deref())
            .await?;
        let store = self.agent_metadata_store()?;
        let records = store.list_teams(&actor.user_id).await?;
        let mut data = Vec::with_capacity(records.len());
        for record in records {
            data.push(self.public_team(actor, record).await?);
        }
        Ok(AgentTeamListResponse { data })
    }

    pub async fn create_agent_team(
        &self,
        actor: &Actor,
        request: AgentTeamCreateRequest,
    ) -> TalosResult<AgentTeam> {
        let _node = self
            .resolve_team_node(actor, request.node_id.as_deref())
            .await?;
        let name = request.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Team name must be between 1 and 80 characters.",
            ));
        }
        let team_id = request
            .team_id
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let store = self.agent_metadata_store()?;
        let record = store.create_team(&actor.user_id, &team_id, name).await?;
        self.public_team(actor, record).await
    }

    pub async fn handoff_agent_leader(
        &self,
        actor: &Actor,
        request: AgentLeaderHandoffRequest,
    ) -> TalosResult<AgentLeaderHandoffResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;

        let outcome = match (request.successor_agent_id, request.new_successor) {
            (Some(successor_agent_id), None) => {
                talos_config::validate_agent_id(&successor_agent_id)?;
                let expected_successor_revision =
                    request.expected_successor_revision.ok_or_else(|| {
                        TalosError::new(
                            ErrorCode::InvalidRequest,
                            "Successor metadata revision is required.",
                        )
                    })?;
                catalog
                    .handoff_leader_to_existing(
                        &actor.user_id,
                        &local.agent_id,
                        request.expected_leader_revision,
                        &successor_agent_id,
                        expected_successor_revision,
                    )
                    .await?
            }
            (None, Some(new_spec)) => {
                talos_config::validate_agent_id(&new_spec.agent_id)?;
                Self::validate_agent_avatar(environment.as_ref(), actor, &new_spec.avatar).await?;
                let successor_local = AgentRef {
                    node_id: local.node_id.clone(),
                    agent_id: new_spec.agent_id.clone(),
                };
                // Validate leader state before creating a new definition unless this is an idempotent replay.
                let leader_membership = catalog
                    .read_agent_membership(&local.agent_id, &actor.user_id)
                    .await?;
                let leader_presentation = catalog
                    .read_agent_presentation(&local.agent_id, &actor.user_id)
                    .await?;
                let is_replay = leader_membership.role == Some(AgentRole::Member)
                    && leader_presentation.as_ref().map(|p| p.revision)
                        == Some(request.expected_leader_revision.saturating_add(1));
                if !is_replay {
                    if leader_membership.team_id.is_none() {
                        return Err(TalosError::new(
                            ErrorCode::InvalidRequest,
                            "Leader Agent does not belong to a Team.",
                        ));
                    }
                    if leader_membership.role != Some(AgentRole::Leader)
                        || leader_presentation.as_ref().map(|p| p.revision)
                            != Some(request.expected_leader_revision)
                    {
                        return Err(TalosError::new(
                            ErrorCode::Conflict,
                            "Team leadership changed; reload before retrying.",
                        ));
                    }
                }
                let claim = catalog
                    .reserve_name(&successor_local, &new_spec.name)
                    .await?;
                let create_result = environment
                    .create_agent_definition(
                        crate::access::environment_context(actor),
                        AgentDefinitionCreateParams {
                            agent_id: successor_local.agent_id.clone(),
                            name: new_spec.name.clone(),
                            enabled: new_spec.enabled,
                            description: new_spec.description,
                            provider_kind: new_spec.provider_kind,
                        },
                    )
                    .await;
                let definition = self
                    .settle_agent_name_claim(
                        catalog,
                        &successor_local,
                        &new_spec.name,
                        claim,
                        create_result,
                    )
                    .await?;
                let change =
                    super::facade::presentation(new_spec.avatar, new_spec.model_selection, 0)?;
                match catalog
                    .handoff_leader_to_new(
                        &actor.user_id,
                        &local.agent_id,
                        request.expected_leader_revision,
                        &successor_local,
                        &AgentDefinitionObservation::from(&definition),
                        &change,
                    )
                    .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        if !is_replay {
                            let _ = environment
                                .delete_agent_definition(
                                    crate::access::environment_context(actor),
                                    AgentDefinitionDeleteParams {
                                        agent_id: successor_local.agent_id.clone(),
                                        expected_definition_revision: definition
                                            .definition_revision,
                                    },
                                )
                                .await;
                            let _ = catalog.release_name(&successor_local, &new_spec.name).await;
                        }
                        return Err(error);
                    }
                }
            }
            _ => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Specify either an existing successorAgentId or a newSuccessor.",
                ));
            }
        };

        let prev_ref = AgentRef {
            node_id: local.node_id.clone(),
            agent_id: outcome.previous_leader_id.clone(),
        };
        let next_ref = AgentRef {
            node_id: local.node_id.clone(),
            agent_id: outcome.new_leader_id.clone(),
        };
        let prev_def = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                AgentDefinitionReadParams {
                    agent_id: prev_ref.agent_id.clone(),
                },
            )
            .await?;
        let next_def = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                AgentDefinitionReadParams {
                    agent_id: next_ref.agent_id.clone(),
                },
            )
            .await?;
        let prev_public = self.public_agent_ref(actor, &prev_ref).await?;
        let next_public = self.public_agent_ref(actor, &next_ref).await?;
        let prev_meta = Some(Self::decode_presentation(
            &prev_public,
            outcome.previous_leader.presentation,
        )?);
        let next_meta = Some(Self::decode_presentation(
            &next_public,
            outcome.new_leader.presentation,
        )?);
        Ok(AgentLeaderHandoffResponse {
            team_id: outcome.team_id,
            previous_leader: super::facade::agent_info(
                prev_public,
                prev_def,
                prev_meta,
                outcome.previous_leader.team_id,
                outcome.previous_leader.role,
            )
            .summary,
            new_leader: super::facade::agent_info(
                next_public,
                next_def,
                next_meta,
                outcome.new_leader.team_id,
                outcome.new_leader.role,
            )
            .summary,
        })
    }

    pub async fn move_agent_team(
        &self,
        actor: &Actor,
        request: AgentMoveTeamRequest,
    ) -> TalosResult<AgentMoveTeamResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        if let Some(successor_id) = &request.successor_agent_id {
            talos_config::validate_agent_id(successor_id)?;
        }
        let catalog = self.agent_metadata_store()?;
        let (_inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;

        let outcome = catalog
            .move_agent_team(
                &actor.user_id,
                &local.agent_id,
                request.expected_metadata_revision,
                &request.target_team_id,
                request.successor_agent_id.as_deref(),
                request.expected_successor_revision,
            )
            .await?;

        let moved_def = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                AgentDefinitionReadParams {
                    agent_id: local.agent_id.clone(),
                },
            )
            .await?;
        let moved_public = self.public_agent_ref(actor, &local).await?;
        let moved_meta = Some(Self::decode_presentation(
            &moved_public,
            outcome.agent.presentation,
        )?);
        let agent = super::facade::agent_info(
            moved_public,
            moved_def,
            moved_meta,
            outcome.agent.team_id,
            outcome.agent.role,
        )
        .summary;

        let new_source_leader = match (outcome.new_source_leader_id, outcome.new_source_leader) {
            (Some(leader_id), Some(state)) => {
                let leader_local = AgentRef {
                    node_id: local.node_id.clone(),
                    agent_id: leader_id,
                };
                let leader_def = environment
                    .read_agent_definition(
                        crate::access::environment_context(actor),
                        AgentDefinitionReadParams {
                            agent_id: leader_local.agent_id.clone(),
                        },
                    )
                    .await?;
                let leader_public = self.public_agent_ref(actor, &leader_local).await?;
                let leader_meta = Some(Self::decode_presentation(
                    &leader_public,
                    state.presentation,
                )?);
                Some(
                    super::facade::agent_info(
                        leader_public,
                        leader_def,
                        leader_meta,
                        state.team_id,
                        state.role,
                    )
                    .summary,
                )
            }
            _ => None,
        };

        Ok(AgentMoveTeamResponse {
            agent,
            new_source_leader,
        })
    }
}

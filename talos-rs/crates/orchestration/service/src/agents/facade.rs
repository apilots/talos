//! Coordinate SQLite commits and local Agent runtime publication.
use crate::{Actor, TalosService};
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionReadParams,
    AgentDefinitionUpdateParams, AgentPresentation,
};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::agent::AgentStore;
use talos_types::*;

pub(super) async fn read_definition(
    environment: &dyn agent_protocol::NodeEnvironment,
    actor: &Actor,
    agent_id: &str,
) -> TalosResult<AgentDefinitionInfo> {
    environment
        .read_agent_definition(
            crate::access::environment_context(actor),
            AgentDefinitionReadParams {
                agent_id: agent_id.to_owned(),
            },
        )
        .await
}

impl TalosService {
    pub async fn agent_provider_account_status(
        &self,
        actor: &Actor,
        request: AgentProviderAccountStatusRequest,
    ) -> TalosResult<AgentProviderAccountStatusResponse> {
        self.agent_management_environment(actor, &request.node_id)
            .await?
            .agent_provider_account_status(
                crate::access::environment_context(actor),
                agent_protocol::ModelListParams {
                    provider_kind: Some(request.provider_kind),
                    agent_id: None,
                    refresh: request.refresh,
                    prewarm: None,
                },
            )
            .await
    }

    pub async fn list_agent_providers(
        &self,
        actor: &Actor,
        request: GetNodeRequest,
    ) -> TalosResult<AgentProviderListResponse> {
        let node_id = self
            .resolve_computer_metadata_node(actor, &request.node_id)
            .await?;
        if self
            .selected_metadata_node(actor)
            .await?
            .is_some_and(|selected| selected != node_id)
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer was not found.",
            ));
        }
        let environment = self.access.local_environment(actor, &node_id).await?;
        environment
            .list_agent_providers(crate::access::environment_context(actor))
            .await
    }

    pub(crate) async fn agent_management_environment(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        let node_id = self.agent_management_node(actor, node).await?;
        self.access.local_environment(actor, &node_id).await
    }

    pub(crate) async fn agent_management_node(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<String> {
        let (node_id, _) = self.read_computer_with_metadata_node(actor, node).await?;
        self.ensure_agent_definition_management(actor, &node_id)
            .await?;
        Ok(node_id)
    }

    pub fn with_agent_runtime(mut self, runtime: super::AgentDefinitions) -> Self {
        self.agent_runtime = Some(runtime);
        self
    }

    pub(super) fn definitions(&self) -> TalosResult<&super::AgentDefinitions> {
        self.agent_runtime.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Agent runtime is unavailable.",
            )
        })
    }

    /// Install the local Agent store.
    pub fn with_agent_management(mut self, store: Arc<dyn AgentStore>) -> Self {
        self.sessions.set_agent_metadata(store.clone());
        self.agent_metadata = Some(store);
        self
    }
    pub(super) fn agent_metadata_store(&self) -> TalosResult<&dyn AgentStore> {
        self.agent_metadata.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Agent management is unavailable.",
            )
        })
    }
    pub(crate) async fn selected_metadata_node(
        &self,
        actor: &Actor,
    ) -> TalosResult<Option<String>> {
        match actor.selected_computer.as_deref() {
            Some(selected) => Ok(Some(
                self.resolve_computer_metadata_node(actor, selected).await?,
            )),
            None => Ok(None),
        }
    }
    pub(super) async fn agent_target(
        &self,
        actor: &Actor,
        target: &AgentRef,
    ) -> TalosResult<AgentRef> {
        talos_config::validate_agent_id(&target.agent_id)?;
        let target_node = self
            .resolve_computer_metadata_node(actor, &target.node_id)
            .await?;
        if self
            .selected_metadata_node(actor)
            .await?
            .is_some_and(|selected| selected != target_node)
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                format!("Agent {} was not found.", target.agent_id),
            ));
        }
        let (node_id, _) = self
            .read_computer_with_metadata_node(actor, &target.node_id)
            .await?;
        Ok(AgentRef {
            node_id,
            agent_id: target.agent_id.clone(),
        })
    }
    pub(super) async fn public_agent_ref(
        &self,
        actor: &Actor,
        target: &AgentRef,
    ) -> TalosResult<AgentRef> {
        let alias = self.local_computer(actor).await?.node_id;
        Ok(AgentRef {
            node_id: super::catalog::public_node_id(&target.node_id, alias.as_deref()).to_owned(),
            agent_id: target.agent_id.clone(),
        })
    }
    pub(crate) async fn ensure_agent_definition_management(
        &self,
        actor: &Actor,
        _node_id: &str,
    ) -> TalosResult<()> {
        if !actor.auth_disabled && actor.user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Agent management requires an authenticated actor.",
            ));
        }
        Ok(())
    }
    pub(super) async fn validate_agent_avatar(
        environment: &dyn agent_protocol::NodeEnvironment,
        actor: &Actor,
        avatar: &AgentAvatar,
    ) -> TalosResult<()> {
        if let AgentAvatar::Image { file_id } = avatar {
            let file = environment
                .read_file(
                    crate::access::environment_context(actor),
                    FileReadRequest {
                        file_id: file_id.clone(),
                    },
                )
                .await?;
            if file.file_id != *file_id || !file.mime_type.starts_with("image/") {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Agent avatar must reference an authorized image file.",
                ));
            }
        }
        Ok(())
    }
    pub async fn read_agent(
        &self,
        actor: &Actor,
        request: AgentReadRequest,
    ) -> TalosResult<AgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let _inventory = self
            .execution_gate
            .for_key(&local.node_id)
            .read_owned()
            .await;
        let environment = self.access.local_environment(actor, &local.node_id).await?;
        let definition = read_definition(environment.as_ref(), actor, &local.agent_id).await?;
        let metadata = catalog
            .read_agent_presentation(&local.agent_id, &actor.user_id)
            .await?
            .map(|value| Self::decode_presentation(&local, value))
            .transpose()?;
        let membership = catalog
            .read_agent_membership(&local.agent_id, &actor.user_id)
            .await?;
        let public_ref = self.public_agent_ref(actor, &local).await?;
        let mut info = agent_info(
            public_ref,
            definition,
            metadata,
            membership.team_id,
            membership.role,
        );
        let inherited = catalog
            .inherited_sessions(&actor.user_id, &local.agent_id)
            .await?;
        info.inherited_session_ids = (!inherited.is_empty()).then_some(inherited);
        Ok(info)
    }
    /// Returns the confirmed definition and user presentation.
    /// Retry uncertain creates with the same immutable Agent ID.
    pub async fn create_agent(
        &self,
        actor: &Actor,
        request: AgentCreateRequest,
    ) -> TalosResult<AgentInfo> {
        let service = self.clone();
        let actor = actor.clone();
        self.turns
            .run_foreground_admission(
                async move { service.create_agent_inner(&actor, request).await },
            )
            .await
    }

    async fn create_agent_inner(
        &self,
        actor: &Actor,
        request: AgentCreateRequest,
    ) -> TalosResult<AgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;
        Self::validate_agent_avatar(environment.as_ref(), actor, &request.avatar).await?;
        let params = AgentDefinitionCreateParams {
            agent_id: local.agent_id.clone(),
            name: request.name,
            enabled: request.enabled,
            description: request.description,
            provider_kind: request.provider_kind,
        };
        if let Some(value) = catalog
            .read_agent_presentation(&local.agent_id, &actor.user_id)
            .await?
        {
            let record = Self::decode_presentation(&local, value)?;
            let membership = catalog
                .read_agent_membership(&local.agent_id, &actor.user_id)
                .await?;
            let definition = read_definition(environment.as_ref(), actor, &local.agent_id).await?;
            if super::AgentDefinitions::matches_create(&definition, &params)
                && record.avatar == request.avatar
                && record.model_selection == request.model_selection
                && request
                    .team_id
                    .as_deref()
                    .is_none_or(|tid| membership.team_id.as_deref() == Some(tid))
            {
                let public_ref = self.public_agent_ref(actor, &local).await?;
                return Ok(agent_info(
                    public_ref,
                    definition,
                    Some(record),
                    membership.team_id,
                    membership.role,
                ));
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent already exists with different settings.",
            ));
        }
        let definitions = self.definitions()?;
        let publication = definitions.begin_change().await;
        let (definition, plan) = definitions.prepare_create(params)?;
        let change = presentation(request.avatar, request.model_selection, 0)?;
        let saved = catalog
            .save_agent_with_team(
                &local,
                &actor.user_id,
                &definition,
                &change,
                request.team_id.as_deref(),
            )
            .await?;
        plan.publish();
        drop(publication);
        let metadata = Some(Self::decode_presentation(&local, saved.presentation)?);
        let public_ref = self.public_agent_ref(actor, &local).await?;
        Ok(agent_info(
            public_ref,
            definition,
            metadata,
            saved.team_id,
            saved.role,
        ))
    }
    /// Returns the confirmed definition and user presentation.
    pub async fn update_agent(
        &self,
        actor: &Actor,
        request: AgentUpdateRequest,
    ) -> TalosResult<AgentInfo> {
        let service = self.clone();
        let actor = actor.clone();
        self.turns
            .run_foreground_admission(
                async move { service.update_agent_inner(&actor, request).await },
            )
            .await
    }

    async fn update_agent_inner(
        &self,
        actor: &Actor,
        request: AgentUpdateRequest,
    ) -> TalosResult<AgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;
        Self::validate_agent_avatar(environment.as_ref(), actor, &request.avatar).await?;
        let previous = catalog
            .read_agent_presentation(&local.agent_id, &actor.user_id)
            .await?
            .map(|value| Self::decode_presentation(&local, value))
            .transpose()?;
        if previous.as_ref().map(|record| record.metadata_revision)
            != request.expected_metadata_revision
        {
            if let Some(record) = previous.filter(|record| {
                request
                    .expected_metadata_revision
                    .is_none_or(|revision| revision < record.metadata_revision)
                    && record.avatar == request.avatar
                    && record.model_selection == request.model_selection
            }) {
                let definition =
                    read_definition(environment.as_ref(), actor, &local.agent_id).await?;
                if definition.name == request.name.trim()
                    && definition.enabled == request.enabled
                    && definition.description == request.description
                {
                    let membership = catalog
                        .read_agent_membership(&local.agent_id, &actor.user_id)
                        .await?;
                    let public_ref = self.public_agent_ref(actor, &local).await?;
                    return Ok(agent_info(
                        public_ref,
                        definition,
                        Some(record),
                        membership.team_id,
                        membership.role,
                    ));
                }
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent metadata changed; reload it before saving.",
            ));
        }
        let definitions = self.definitions()?;
        let publication = definitions.begin_change().await;
        let (definition, plan) = definitions.prepare_update(AgentDefinitionUpdateParams {
            agent_id: local.agent_id.clone(),
            expected_definition_revision: request.expected_definition_revision,
            name: request.name,
            enabled: request.enabled,
            description: request.description,
        })?;
        let change = presentation(
            request.avatar,
            request.model_selection,
            request.expected_metadata_revision.unwrap_or_default(),
        )?;
        let saved = catalog
            .save_agent_with_team(&local, &actor.user_id, &definition, &change, None)
            .await?;
        plan.publish();
        drop(publication);
        let metadata = Some(Self::decode_presentation(&local, saved.presentation)?);
        let public_ref = self.public_agent_ref(actor, &local).await?;
        Ok(agent_info(
            public_ref,
            definition,
            metadata,
            saved.team_id,
            saved.role,
        ))
    }

    pub(super) fn decode_presentation(
        target: &AgentRef,
        v: AgentPresentation,
    ) -> TalosResult<AgentMetadata> {
        let avatar = if v.file_id.is_empty() {
            AgentAvatar::Preset {
                shape: enum_value(v.shape)?,
                color: enum_value(v.color)?,
                material: v.material.map(enum_value).transpose()?,
            }
        } else {
            AgentAvatar::Image { file_id: v.file_id }
        };
        let model_selection = v.model_selection;
        Ok(AgentMetadata {
            agent_ref: target.clone(),
            avatar,
            model_selection,
            metadata_revision: v.revision,
            created_at: v.created_at,
            updated_at: v.updated_at,
        })
    }
    pub async fn delete_agent(
        &self,
        actor: &Actor,
        request: AgentDeleteRequest,
    ) -> TalosResult<AgentDeleteResponse> {
        let service = self.clone();
        let actor = actor.clone();
        self.turns
            .run_foreground_admission(
                async move { service.delete_agent_inner(&actor, request).await },
            )
            .await
    }

    async fn delete_agent_inner(
        &self,
        actor: &Actor,
        request: AgentDeleteRequest,
    ) -> TalosResult<AgentDeleteResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_inventory, _) = self.active_agent_environment(actor, &local.node_id).await?;
        let definitions = self.definitions()?;
        let publication = definitions.begin_change().await;
        let plan = definitions
            .prepare_delete(AgentDefinitionDeleteParams {
                agent_id: local.agent_id.clone(),
                expected_definition_revision: request.expected_definition_revision,
            })
            .await?;
        match definitions.read_definition(&local.agent_id) {
            Ok(current) => catalog.retire_definition(&current, &actor.user_id).await?,
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {}
            Err(error) => return Err(error),
        }
        plan.publish();
        drop(publication);
        definitions.await_removal(&local.agent_id).await?;
        let public_ref = self.public_agent_ref(actor, &local).await?;
        Ok(AgentDeleteResponse {
            agent_ref: public_ref,
        })
    }

    /// Submit an authenticated user text message to an Agent's fixed Primary conversation.
    pub async fn send_agent_message(
        &self,
        actor: &Actor,
        request: AgentSendRequest,
    ) -> TalosResult<StartTurnResponse> {
        if actor.user_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Agent send requires an authenticated user.",
            ));
        }
        if request.client_request_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent send requires a request ID.",
            ));
        }
        if request.text.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Agent send requires non-empty text.",
            ));
        }
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let environment = self.access.local_environment(actor, &local.node_id).await?;
        let definition = read_definition(environment.as_ref(), actor, &local.agent_id).await?;
        let session_id = definition.conversation_session_id.ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                "Agent does not have a fixed conversation.",
            )
        })?;
        let start_request = StartTurnRequest {
            provider_kind: None,
            node_id: Some(local.node_id),
            session_id,
            input: AgentUserInput {
                content: vec![AgentUserContent::Text { text: request.text }],
            },
            git_placement: None,
            model_selection: None,
            user_permission_mode: None,
            project_id: None,
            current_directory: None,
            client_request_id: Some(request.client_request_id.clone()),
        };
        self.start_turn(
            actor,
            talos_types::talos::SessionSource::http(),
            start_request,
            Some(request.client_request_id),
        )
        .await
    }
}
pub(super) fn agent_info(
    target: AgentRef,
    definition: AgentDefinitionInfo,
    mut metadata: Option<AgentMetadata>,
    team_id: Option<String>,
    role: Option<AgentRole>,
) -> AgentInfo {
    if let Some(metadata) = &mut metadata {
        metadata.agent_ref = target.clone();
    }
    AgentInfo {
        inherited_session_ids: None,
        summary: AgentSummary {
            activity: None,
            conversation_session_id: definition.conversation_session_id.clone(),
            agent_ref: target,
            name: definition.name.clone(),
            enabled: definition.enabled,
            provider_kind: definition.provider_kind,
            definition_revision: definition.definition_revision,
            system: definition.system,
            metadata,
            available: definition.enabled && definition.provider_available,
            team_id,
            role,
        },
        definition,
    }
}

fn enum_name<T: serde::Serialize>(value: &T) -> TalosResult<String> {
    serde_json::to_value(value)
        .map_err(|error| {
            TalosError::internal_with_source("Encode Agent presentation value.", error)
        })?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| TalosError::internal("Agent presentation value is invalid."))
}

fn enum_value<T: serde::de::DeserializeOwned>(name: String) -> TalosResult<T> {
    serde_json::from_value(serde_json::Value::String(name))
        .map_err(|e| TalosError::internal_with_source("Invalid Agent presentation.", e))
}
pub(super) fn presentation(
    avatar: AgentAvatar,
    model_selection: Option<ModelSelection>,
    revision: u64,
) -> TalosResult<AgentPresentation> {
    let mut p = AgentPresentation {
        revision,
        model_selection,
        ..Default::default()
    };
    match avatar {
        AgentAvatar::Preset {
            shape,
            color,
            material,
        } => {
            p.material = material.as_ref().map(enum_name).transpose()?;
            p.shape = enum_name(&shape)?;
            p.color = enum_name(&color)?;
        }
        AgentAvatar::Image { file_id } => p.file_id = file_id,
    }
    Ok(p)
}

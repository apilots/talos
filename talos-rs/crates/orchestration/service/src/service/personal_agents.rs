//! Product orchestration; executable definitions remain in Worker YAML.
use super::TalosService;
use crate::Actor;
use agent_protocol::{
    harness_pb::{decode_model_selection, encode_model_selection},
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionObservation,
    AgentDefinitionReadParams, AgentDefinitionUpdateParams, AgentPresentation,
    AgentPresentationRequest, WorkerEnvironment,
};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::personal_agent::{AgentNameClaim, StorageAgentMetadataStore};
use talos_types::*;

impl TalosService {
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
        let environment = if self.node_type == NodeType::Personal || node_id == "embedded" {
            self.access.worker_environment(actor, &node_id).await?
        } else {
            // Remote inventory is an owner-scoped directory read, not a product
            // execution request. Personal Computer execution still requires Relay.
            self.nodes
                .read_computer(
                    actor,
                    GetNodeRequest {
                        node_id: node_id.clone(),
                    },
                )
                .await?;
            self.access
                .coordinator()
                .worker_environment(&node_id, &actor.user_id)
                .await?
        };
        environment
            .list_agent_providers(crate::access::worker_environment_context(actor))
            .await
    }

    pub(crate) async fn agent_management_environment(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        let node_id = self.agent_management_node(actor, node).await?;
        self.access
            .coordinator()
            .worker_environment(&node_id, &actor.user_id)
            .await
    }

    pub(super) async fn agent_management_node(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<String> {
        let (node_id, _) = self.read_computer_with_metadata_node(actor, node).await?;
        self.ensure_agent_definition_management(actor, &node_id)
            .await?;
        Ok(node_id)
    }

    /// Install the presentation and inventory projection for Agent management.
    pub fn with_agent_management(mut self, store: Arc<StorageAgentMetadataStore>) -> Self {
        self.agent_metadata = Some(store);
        self
    }
    pub(super) fn agent_metadata_store(&self) -> TalosResult<&StorageAgentMetadataStore> {
        self.agent_metadata.as_deref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Agent management is unavailable.",
            )
        })
    }
    pub(super) async fn selected_metadata_node(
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
    async fn agent_target(&self, actor: &Actor, target: &AgentRef) -> TalosResult<AgentRef> {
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
    pub(super) async fn ensure_agent_definition_management(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        if self.node_type == NodeType::Managed && node_id == "embedded" {
            self.access.ensure_server_agent_admin(actor)?;
        }
        Ok(())
    }
    async fn validate_agent_avatar(
        environment: &dyn agent_protocol::WorkerEnvironment,
        actor: &Actor,
        avatar: &AgentAvatar,
    ) -> TalosResult<()> {
        if let AgentAvatar::Image { file_id } = avatar {
            let file = environment
                .read_file(
                    crate::access::worker_environment_context(actor),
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
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let environment = self
            .access
            .coordinator()
            .worker_environment(&local.node_id, &actor.user_id)
            .await?;
        let definition = environment
            .read_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionReadParams {
                    agent_id: local.agent_id.clone(),
                },
            )
            .await?;
        let metadata = self
            .agent_presentation(actor, environment.as_ref(), &local, None)
            .await?;
        Ok(agent_info(request.agent_ref, definition, metadata))
    }
    /// Returns the confirmed Worker definition and user presentation.
    /// Retry uncertain creates with the same immutable Agent ID.
    pub async fn create_agent(
        &self,
        actor: &Actor,
        request: AgentCreateRequest,
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let (_admission, _inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;
        Self::validate_agent_avatar(environment.as_ref(), actor, &request.avatar).await?;
        let catalog = self.agent_metadata_store()?;
        if let Some(record) = self
            .agent_presentation(actor, environment.as_ref(), &local, None)
            .await?
        {
            let definition = environment
                .read_agent_definition(
                    crate::access::worker_environment_context(actor),
                    AgentDefinitionReadParams {
                        agent_id: local.agent_id.clone(),
                    },
                )
                .await?;
            if definition.name == request.name.trim()
                && definition.enabled == request.enabled
                && definition.description == request.description
                && definition.provider_kind == request.provider_kind
                && record.avatar == request.avatar
                && record.model_selection == request.model_selection
            {
                return Ok(agent_info(request.agent_ref, definition, Some(record)));
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent already exists with different settings.",
            ));
        }
        let claim = catalog.reserve_name(&local, &request.name).await?;
        let result = environment
            .create_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionCreateParams {
                    agent_id: local.agent_id.clone(),
                    name: request.name.clone(),
                    enabled: request.enabled,
                    description: request.description,
                    provider_kind: request.provider_kind,
                },
            )
            .await;
        let definition = self
            .settle_agent_name_claim(catalog, &local, &request.name, claim, result)
            .await?;
        catalog
            .save_binding(&local, &AgentDefinitionObservation::from(&definition))
            .await?;
        let change = presentation(request.avatar, request.model_selection, 0)?;
        let metadata = self
            .agent_presentation(actor, environment.as_ref(), &local, Some(change))
            .await?;
        Ok(agent_info(request.agent_ref, definition, metadata))
    }
    /// Returns the confirmed Worker definition and user presentation.
    pub async fn update_agent(
        &self,
        actor: &Actor,
        request: AgentUpdateRequest,
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let (_admission, _inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;
        Self::validate_agent_avatar(environment.as_ref(), actor, &request.avatar).await?;
        let catalog = self.agent_metadata_store()?;
        let previous = self
            .agent_presentation(actor, environment.as_ref(), &local, None)
            .await?;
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
                let definition = environment
                    .read_agent_definition(
                        crate::access::worker_environment_context(actor),
                        AgentDefinitionReadParams {
                            agent_id: local.agent_id.clone(),
                        },
                    )
                    .await?;
                if definition.name == request.name.trim()
                    && definition.enabled == request.enabled
                    && definition.description == request.description
                {
                    return Ok(agent_info(request.agent_ref, definition, Some(record)));
                }
            }
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent metadata changed; reload it before saving.",
            ));
        }
        let claim = catalog.reserve_name(&local, &request.name).await?;
        let result = environment
            .update_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionUpdateParams {
                    agent_id: local.agent_id.clone(),
                    expected_definition_revision: request.expected_definition_revision,
                    name: request.name.clone(),
                    enabled: request.enabled,
                    description: request.description,
                },
            )
            .await;
        let definition = self
            .settle_agent_name_claim(catalog, &local, &request.name, claim, result)
            .await?;
        catalog
            .save_binding(&local, &AgentDefinitionObservation::from(&definition))
            .await?;
        let change = presentation(
            request.avatar,
            request.model_selection,
            request.expected_metadata_revision.unwrap_or_default(),
        )?;
        let metadata = self
            .agent_presentation(actor, environment.as_ref(), &local, Some(change))
            .await?;
        Ok(agent_info(request.agent_ref, definition, metadata))
    }
    pub(super) async fn agent_presentation(
        &self,
        actor: &Actor,
        worker: &dyn WorkerEnvironment,
        target: &AgentRef,
        change: Option<AgentPresentation>,
    ) -> TalosResult<Option<AgentMetadata>> {
        let required = change.is_some();
        let response = worker
            .agent_presentation(
                crate::access::worker_environment_context(actor),
                AgentPresentationRequest {
                    agent_id: target.agent_id.clone(),
                    change,
                },
            )
            .await?;
        let Some(v) = response.value else {
            if required {
                return Err(TalosError::internal("Missing Agent presentation receipt."));
            }
            return Ok(None);
        };
        Self::decode_presentation(target, v).map(Some)
    }

    pub(super) fn decode_presentation(
        target: &AgentRef,
        v: AgentPresentation,
    ) -> TalosResult<AgentMetadata> {
        let avatar = if v.file_id.is_empty() {
            AgentAvatar::Preset {
                shape: enum_value(v.shape)?,
                color: enum_value(v.color)?,
            }
        } else {
            AgentAvatar::Image { file_id: v.file_id }
        };
        let model_selection = v
            .model_selection
            .map(|m| decode_model_selection(Some(m)))
            .transpose()?;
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
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_admission, _inventory, environment) =
            self.active_agent_environment(actor, &local.node_id).await?;
        environment
            .delete_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionDeleteParams {
                    agent_id: local.agent_id.clone(),
                    expected_definition_revision: request.expected_definition_revision,
                },
            )
            .await?;
        catalog.retire_definition(&local).await?;
        Ok(AgentDeleteResponse {
            agent_ref: request.agent_ref,
        })
    }
    /// Keep an uncertain write reserved until the target Worker confirms it.
    async fn settle_agent_name_claim(
        &self,
        catalog: &StorageAgentMetadataStore,
        target: &AgentRef,
        name: &str,
        claim: AgentNameClaim,
        result: TalosResult<AgentDefinitionInfo>,
    ) -> TalosResult<AgentDefinitionInfo> {
        let (AgentNameClaim::New, Err(error)) = (claim, &result) else {
            return result;
        };
        let release = match error.error_code() {
            // The Worker rejects these requests before writing the definition.
            ErrorCode::Conflict | ErrorCode::PermissionDenied | ErrorCode::ProviderUnavailable => {
                true
            }
            // A malformed reply can share these codes with a rejection after dispatch.
            ErrorCode::InvalidRequest | ErrorCode::ResourceNotFound => self
                .refresh_agent_inventory_locked(&target.node_id)
                .await
                .inspect_err(talos_logging::report_error)
                .is_ok(),
            _ => false,
        };
        if release {
            if let Err(release_error) = catalog.release_name(target, name).await {
                talos_logging::report_error(&release_error);
            }
        }
        result
    }
}
fn agent_info(
    target: AgentRef,
    definition: AgentDefinitionInfo,
    mut metadata: Option<AgentMetadata>,
) -> PersonalAgentInfo {
    if let Some(metadata) = &mut metadata {
        metadata.agent_ref = target.clone();
    }
    PersonalAgentInfo {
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
fn presentation(
    avatar: AgentAvatar,
    model_selection: Option<ModelSelection>,
    revision: u64,
) -> TalosResult<AgentPresentation> {
    let mut p = AgentPresentation {
        revision,
        model_selection: model_selection.map(encode_model_selection),
        ..Default::default()
    };
    match avatar {
        AgentAvatar::Preset { shape, color } => {
            p.shape = enum_name(&shape)?;
            p.color = enum_name(&color)?;
        }
        AgentAvatar::Image { file_id } => p.file_id = file_id,
    }
    Ok(p)
}

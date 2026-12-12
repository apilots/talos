//! Product orchestration; executable definitions remain in Worker YAML.
use super::TalosService;
use crate::Actor;
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionObservation,
    AgentDefinitionReadParams, AgentDefinitionUpdateParams, WorkerEnvironment,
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
        let (node_id, _) = self
            .read_computer_with_metadata_node(actor, &request.node_id)
            .await?;
        self.ensure_agent_definition_management(actor, &node_id)
            .await?;
        self.access
            .coordinator()
            .worker_environment(&node_id, &actor.user_id)
            .await?
            .list_agent_providers(
                crate::access::worker_environment_context(actor),
                Default::default(),
            )
            .await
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
    async fn agent_target(&self, actor: &Actor, target: &AgentRef) -> TalosResult<AgentRef> {
        talos_config::validate_agent_id(&target.agent_id)?;
        let (node_id, _) = self
            .read_computer_with_metadata_node(actor, &target.node_id)
            .await?;
        Ok(AgentRef {
            node_id,
            agent_id: target.agent_id.clone(),
        })
    }
    async fn ensure_agent_definition_management(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        if self.node_type == NodeType::Managed && node_id == "embedded" {
            self.access.ensure_product_config_access(actor).await?;
        }
        Ok(())
    }
    async fn validate_agent_avatar(&self, actor: &Actor, avatar: &AgentAvatar) -> TalosResult<()> {
        if let AgentAvatar::Image { file_id } = avatar {
            let file = self
                .files
                .read(
                    actor,
                    FileReadRequest {
                        file_id: file_id.clone(),
                    },
                )
                .await?;
            if !file.file.mime_type.starts_with("image/") {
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
            .agent_metadata_store()?
            .read(&actor.user_id, &local)
            .await?
            .map(|record| record.metadata);
        let providers = available_agent_providers(environment.as_ref(), actor).await?;
        Ok(agent_info(
            request.agent_ref,
            definition,
            metadata,
            &providers,
        ))
    }
    /// Returns the confirmed Worker definition and product metadata.
    /// Retry uncertain creates with the same immutable Agent ID.
    pub async fn create_agent(
        &self,
        actor: &Actor,
        request: AgentCreateRequest,
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        self.validate_agent_avatar(actor, &request.avatar).await?;
        let (_admission, _inventory, environment) = self
            .active_agent_environment(actor, &request.agent_ref.node_id, &local.node_id)
            .await?;
        let providers = available_agent_providers(environment.as_ref(), actor).await?;
        let catalog = self.agent_metadata_store()?;
        if let Some(record) = catalog.read(&actor.user_id, &local).await? {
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
                && record.metadata.avatar == request.avatar
                && record.metadata.model_selection == request.model_selection
            {
                return Ok(agent_info(
                    request.agent_ref,
                    definition,
                    Some(record.metadata),
                    &providers,
                ));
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
        let metadata = self
            .save_agent_metadata(
                actor,
                &local,
                &AgentDefinitionObservation {
                    provider_available: providers.contains(&definition.provider_kind),
                    ..AgentDefinitionObservation::from(&definition)
                },
                None,
                request.avatar,
                request.model_selection,
            )
            .await?;
        Ok(agent_info(
            request.agent_ref,
            definition,
            Some(metadata),
            &providers,
        ))
    }
    /// Returns the confirmed Worker definition and product metadata.
    pub async fn update_agent(
        &self,
        actor: &Actor,
        request: AgentUpdateRequest,
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        self.validate_agent_avatar(actor, &request.avatar).await?;
        let (_admission, _inventory, environment) = self
            .active_agent_environment(actor, &request.agent_ref.node_id, &local.node_id)
            .await?;
        let providers = available_agent_providers(environment.as_ref(), actor).await?;
        let catalog = self.agent_metadata_store()?;
        let previous = catalog.read(&actor.user_id, &local).await?;
        if previous
            .as_ref()
            .map(|record| record.metadata.metadata_revision)
            != request.expected_metadata_revision
        {
            if let Some(record) = previous.filter(|record| {
                request
                    .expected_metadata_revision
                    .is_none_or(|revision| revision < record.metadata.metadata_revision)
                    && record.metadata.avatar == request.avatar
                    && record.metadata.model_selection == request.model_selection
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
                    return Ok(agent_info(
                        request.agent_ref,
                        definition,
                        Some(record.metadata),
                        &providers,
                    ));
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
        let metadata = self
            .save_agent_metadata(
                actor,
                &local,
                &AgentDefinitionObservation {
                    provider_available: providers.contains(&definition.provider_kind),
                    ..AgentDefinitionObservation::from(&definition)
                },
                request.expected_metadata_revision,
                request.avatar,
                request.model_selection,
            )
            .await?;
        Ok(agent_info(
            request.agent_ref,
            definition,
            Some(metadata),
            &providers,
        ))
    }
    async fn save_agent_metadata(
        &self,
        actor: &Actor,
        local: &AgentRef,
        definition: &AgentDefinitionObservation,
        expected_metadata_revision: Option<u64>,
        avatar: AgentAvatar,
        model_selection: Option<talos_types::ModelSelection>,
    ) -> TalosResult<AgentMetadata> {
        Ok(self
            .agent_metadata_store()?
            .save_definition(
                &actor.user_id,
                local,
                definition,
                expected_metadata_revision,
                avatar,
                model_selection,
            )
            .await?
            .metadata)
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
        let (_admission, _inventory, environment) = self
            .active_agent_environment(actor, &request.agent_ref.node_id, &local.node_id)
            .await?;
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
            ErrorCode::Conflict | ErrorCode::PermissionDenied => true,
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
    available_providers: &[AgentProviderKind],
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
            available: definition.enabled
                && available_providers.contains(&definition.provider_kind),
        },
        definition,
    }
}

async fn available_agent_providers(
    environment: &dyn WorkerEnvironment,
    actor: &Actor,
) -> TalosResult<Vec<AgentProviderKind>> {
    Ok(environment
        .list_agent_providers(
            crate::access::worker_environment_context(actor),
            Default::default(),
        )
        .await?
        .data
        .into_iter()
        .filter(|provider| provider.available)
        .map(|provider| provider.provider_kind)
        .collect())
}

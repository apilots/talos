//! Product orchestration; executable definitions remain in Worker YAML.
use super::TalosService;
use crate::Actor;
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionReadParams,
    AgentDefinitionUpdateParams,
};
use std::{future::Future, sync::Arc};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::personal_agent::StorageAgentMetadataStore;
use talos_types::*;

/// Composition supplies the existing Agent directory owner's asynchronous refresh operation.
/// No transport clients, registries or Worker lifecycle are owned by this service.
pub type AgentInventoryRefresh =
    Arc<dyn Fn(String) -> agent_protocol::AgentFuture<'static, TalosResult<()>> + Send + Sync>;

impl TalosService {
    pub fn with_agent_management(
        mut self,
        store: Arc<StorageAgentMetadataStore>,
        inventory: AgentInventoryRefresh,
    ) -> Self {
        self.agent_metadata = Some(store);
        self.agent_inventory_refresh = Some(inventory);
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
        let node_id = self
            .resolve_computer_metadata_node(actor, &target.node_id)
            .await?;
        self.read_computer(
            actor,
            GetNodeRequest {
                node_id: target.node_id.clone(),
            },
        )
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
    pub async fn list_agent_providers(
        &self,
        actor: &Actor,
        request: AgentProvidersRequest,
    ) -> TalosResult<AgentProviderCatalog> {
        self.worker_environment(actor, Some(&request.node_id))
            .await?
            .list_agent_providers(
                crate::access::worker_environment_context(actor),
                agent_protocol::AgentProviderListParams {},
            )
            .await
    }
    pub async fn read_agent(
        &self,
        actor: &Actor,
        request: AgentReadRequest,
    ) -> TalosResult<PersonalAgentInfo> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        let definition = self
            .worker_environment(actor, Some(&request.agent_ref.node_id))
            .await?
            .read_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionReadParams {
                    agent_id: local.agent_id.clone(),
                },
            )
            .await?;
        if !definition.system {
            self.ensure_agent_definition_management(actor, &local.node_id)
                .await?;
        }
        let metadata = self
            .agent_metadata_store()?
            .read(&actor.user_id, &local)
            .await?
            .map(|record| record.metadata);
        Ok(agent_info(request.agent_ref, definition, metadata))
    }
    /// The caller retains its immutable ID across uncertain replies and incomplete saves.
    pub async fn create_agent(
        &self,
        actor: &Actor,
        request: AgentCreateRequest,
    ) -> TalosResult<AgentSaveResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        self.validate_agent_avatar(actor, &request.avatar).await?;
        let previous = self
            .agent_metadata_store()?
            .read(&actor.user_id, &local)
            .await?
            .map(|record| record.metadata);
        let name_write_guard = self.agent_metadata_store()?.lock_name_writes().await;
        let (_admission, environment) = self
            .active_worker_environment(actor, Some(&request.agent_ref.node_id))
            .await?;
        let context = crate::access::worker_environment_context(actor);
        let definition = self
            .write_reserved_agent_definition(&local, &request.name, || async {
                environment
                    .create_agent_definition(
                        context,
                        AgentDefinitionCreateParams {
                            agent_id: local.agent_id.clone(),
                            name: request.name.clone(),
                            enabled: request.enabled,
                            description: request.description,
                            instructions: request.instructions,
                            provider_kind: request.provider_kind,
                        },
                    )
                    .await
            })
            .await?;
        drop(name_write_guard);
        let mut agent = agent_info(request.agent_ref, definition, previous);
        let result = self
            .finish_agent_save(
                actor,
                &local,
                &mut agent,
                None,
                request.avatar,
                request.model_selection,
            )
            .await;
        Ok(save_result(agent, result))
    }
    pub async fn update_agent(
        &self,
        actor: &Actor,
        request: AgentUpdateRequest,
    ) -> TalosResult<AgentSaveResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        self.validate_agent_avatar(actor, &request.avatar).await?;
        let previous = self
            .agent_metadata_store()?
            .read(&actor.user_id, &local)
            .await?
            .map(|record| record.metadata);
        let name_write_guard = self.agent_metadata_store()?.lock_name_writes().await;
        let (_admission, environment) = self
            .active_worker_environment(actor, Some(&request.agent_ref.node_id))
            .await?;
        let context = crate::access::worker_environment_context(actor);
        let definition = self
            .write_reserved_agent_definition(&local, &request.name, || async {
                environment
                    .update_agent_definition(
                        context,
                        AgentDefinitionUpdateParams {
                            agent_id: local.agent_id.clone(),
                            expected_definition_revision: request.expected_definition_revision,
                            name: request.name.clone(),
                            enabled: request.enabled,
                            description: request.description,
                            instructions: request.instructions,
                        },
                    )
                    .await
            })
            .await?;
        drop(name_write_guard);
        let mut agent = agent_info(request.agent_ref, definition, previous);
        let result = self
            .finish_agent_save(
                actor,
                &local,
                &mut agent,
                request.expected_metadata_revision,
                request.avatar,
                request.model_selection,
            )
            .await;
        Ok(save_result(agent, result))
    }
    async fn finish_agent_save(
        &self,
        actor: &Actor,
        local: &AgentRef,
        agent: &mut PersonalAgentInfo,
        expected_metadata_revision: Option<u64>,
        avatar: AgentAvatar,
        model_selection: Option<talos_types::ModelSelection>,
    ) -> TalosResult<()> {
        agent.summary.available = false;
        self.refresh_agent_inventory(&local.node_id).await?;
        agent.summary.available = agent.definition.enabled;
        let mut metadata = self
            .agent_metadata_store()?
            .update(
                &actor.user_id,
                local,
                expected_metadata_revision,
                avatar,
                model_selection,
            )
            .await?
            .metadata;
        metadata.agent_ref = agent.summary.agent_ref.clone();
        agent.summary.metadata = Some(metadata);
        Ok(())
    }
    pub async fn delete_agent(
        &self,
        actor: &Actor,
        request: AgentDeleteRequest,
    ) -> TalosResult<AgentDeleteResponse> {
        let local = self.agent_target(actor, &request.agent_ref).await?;
        let name_write_guard = self.agent_metadata_store()?.lock_name_writes().await;
        let (_admission, environment) = self
            .active_worker_environment(actor, Some(&request.agent_ref.node_id))
            .await?;
        self.ensure_agent_definition_management(actor, &local.node_id)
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
        self.agent_metadata_store()?
            .release_all_names(&local)
            .await?;
        drop(name_write_guard);
        let result = self.refresh_agent_inventory(&local.node_id).await;
        Ok(AgentDeleteResponse {
            agent_ref: request.agent_ref,
            error: result.err().map(public_error),
        })
    }
    async fn refresh_agent_inventory(&self, node_id: &str) -> TalosResult<()> {
        self.agent_inventory_refresh.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Agent directory refresh is unavailable.",
            )
        })?(node_id.to_owned())
        .await
    }
    async fn write_reserved_agent_definition<F, Fut>(
        &self,
        local: &AgentRef,
        name: &str,
        write: F,
    ) -> TalosResult<AgentDefinitionInfo>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = TalosResult<AgentDefinitionInfo>>,
    {
        let (newly_reserved, previous_name) = self
            .agent_metadata_store()?
            .reserve_name(local, name)
            .await?;
        match write().await {
            Ok(definition) => {
                if let Some(previous_name) = previous_name
                    .filter(|previous_name| !previous_name.trim().eq_ignore_ascii_case(name.trim()))
                {
                    self.agent_metadata_store()?
                        .release_name(local, &previous_name)
                        .await?;
                }
                Ok(definition)
            }
            Err(error) => {
                if newly_reserved
                    && !matches!(
                        error.error_code(),
                        ErrorCode::ServiceUnavailable
                            | ErrorCode::InternalError
                            | ErrorCode::Timeout
                    )
                {
                    self.agent_metadata_store()?
                        .release_name(local, name)
                        .await?;
                }
                Err(error)
            }
        }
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
            available: definition.enabled,
        },
        definition,
    }
}
fn public_error(error: TalosError) -> talos_error::ApiError {
    talos_logging::report_error(&error);
    error.to_api_error()
}
fn save_result(agent: PersonalAgentInfo, result: TalosResult<()>) -> AgentSaveResponse {
    AgentSaveResponse {
        agent,
        error: result.err().map(public_error),
    }
}

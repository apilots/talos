//! Product orchestration; executable definitions remain in Worker YAML.
use super::TalosService;
use crate::Actor;
use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, AgentDefinitionObservation,
    AgentDefinitionReadParams, AgentDefinitionUpdateParams, WorkerEnvironment,
};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::personal_agent::{AgentNameReservation, StorageAgentMetadataStore};
use talos_types::*;
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard};

impl TalosService {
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
        let (_admission, _inventory, environment) = self
            .reserve_agent_name(actor, &request.agent_ref.node_id, &local, &request.name)
            .await?;
        let result = environment
            .create_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionCreateParams {
                    agent_id: local.agent_id.clone(),
                    name: request.name,
                    enabled: request.enabled,
                    description: request.description,
                    instructions: request.instructions,
                    provider_kind: request.provider_kind,
                },
            )
            .await;
        let definition = self
            .reconcile_failed_definition_write(&local.node_id, result)
            .await?;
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
        let (_admission, _inventory, environment) = self
            .reserve_agent_name(actor, &request.agent_ref.node_id, &local, &request.name)
            .await?;
        let result = environment
            .update_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionUpdateParams {
                    agent_id: local.agent_id.clone(),
                    expected_definition_revision: request.expected_definition_revision,
                    name: request.name,
                    enabled: request.enabled,
                    description: request.description,
                    instructions: request.instructions,
                },
            )
            .await;
        let definition = self
            .reconcile_failed_definition_write(&local.node_id, result)
            .await?;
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
        let mut metadata = self
            .agent_metadata_store()?
            .save_definition(
                &actor.user_id,
                local,
                &AgentDefinitionObservation::from(&agent.definition),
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
        self.ensure_agent_definition_management(actor, &local.node_id)
            .await?;
        let catalog = self.agent_metadata_store()?;
        let (_admission, _inventory, environment) = self
            .active_agent_environment(actor, &request.agent_ref.node_id, &local.node_id)
            .await?;
        let result = environment
            .delete_agent_definition(
                crate::access::worker_environment_context(actor),
                AgentDefinitionDeleteParams {
                    agent_id: local.agent_id.clone(),
                    expected_definition_revision: request.expected_definition_revision,
                },
            )
            .await;
        self.reconcile_failed_definition_write(&local.node_id, result)
            .await?;
        let result = catalog.retire_definition(&local).await;
        Ok(AgentDeleteResponse {
            agent_ref: request.agent_ref,
            error: result.err().map(public_error),
        })
    }
    async fn reserve_agent_name(
        &self,
        actor: &Actor,
        computer_id: &str,
        local: &AgentRef,
        name: &str,
    ) -> TalosResult<(
        Option<OwnedRwLockReadGuard<()>>,
        OwnedRwLockWriteGuard<()>,
        Arc<dyn WorkerEnvironment>,
    )> {
        let store = self.agent_metadata_store()?;
        let active = self
            .active_agent_environment(actor, computer_id, &local.node_id)
            .await?;
        match store.reserve_name(local, name).await? {
            AgentNameReservation::Reserved => return Ok(active),
            AgentNameReservation::Occupied => return Err(name_conflict()),
            AgentNameReservation::Pending { node_id } => {
                // Cross-Computer retries never take two lifecycle guards at once.
                drop(active);
                let _inventory = self.lock_agent_inventory(&node_id).await;
                if !self.reconcile_agent_names(&node_id).await {
                    return Err(name_conflict());
                }
            }
        }
        let active = self
            .active_agent_environment(actor, computer_id, &local.node_id)
            .await?;
        match store.reserve_name(local, name).await? {
            AgentNameReservation::Reserved => Ok(active),
            AgentNameReservation::Occupied | AgentNameReservation::Pending { .. } => {
                Err(name_conflict())
            }
        }
    }

    /// Called under the Computer's inventory guard. A failed reply leaves the
    /// mutation's outcome unknown until the Worker reports its current inventory.
    async fn reconcile_failed_definition_write<T>(
        &self,
        node_id: &str,
        result: TalosResult<T>,
    ) -> TalosResult<T> {
        if result.is_err() {
            // Preserve the original error. If the Worker cannot be reached,
            // reconnect or the next name claim will reconcile the reservation.
            self.reconcile_agent_names(node_id).await;
        }
        result
    }

    async fn reconcile_agent_names(&self, node_id: &str) -> bool {
        self.refresh_agent_inventory_locked(node_id)
            .await
            .inspect_err(|error| {
                if !matches!(
                    error.error_code(),
                    ErrorCode::ServiceUnavailable | ErrorCode::Timeout
                ) {
                    talos_logging::report_error(error);
                }
            })
            .is_ok()
    }
}
fn name_conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "An Agent with this name already exists on the Server.",
    )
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

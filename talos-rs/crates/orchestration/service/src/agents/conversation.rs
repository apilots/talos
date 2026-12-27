//! Resolve dedicated conversations against the current Agent definition.
use crate::{Actor, TalosService};
use std::path::PathBuf;
use talos_error::{TalosError, TalosResult};

impl TalosService {
    /// Creating a Routine may be the first use of an owned Agent's fixed Primary.
    pub(crate) async fn initialize_routine_primary(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> TalosResult<()> {
        let Some((agent_id, false)) = self.sessions.find_agent_conversation(session_id).await?
        else {
            return Ok(());
        };
        let target = self
            .agent_target(
                actor,
                &talos_types::AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id,
                },
            )
            .await?;
        self.ensure_agent_definition_management(actor, &target.node_id)
            .await?;
        let _inventory = self.lock_agent_inventory(&target.node_id).await;
        let catalog = self.agent_metadata_store()?;
        if catalog
            .read_agent_membership(&target.agent_id, &actor.user_id)
            .await?
            .team_id
            .is_none()
            || self.sessions.load_binding(session_id).await?.is_some()
        {
            return Ok(());
        }
        self.create_session_record(
            actor,
            crate::sessions::CreateSessionRequest {
                session_id: session_id.into(),
                provider_kind: None,
                node_id: Some(target.node_id),
                source: talos_types::talos::SessionSource::system(),
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
            },
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn resolve_new_session_ownership(
        &self,
        actor: &Actor,
        session_id: &str,
        requested_provider_kind: Option<talos_types::AgentProviderKind>,
        node_id: Option<&str>,
        project_id: Option<&str>,
        current_directory: Option<&PathBuf>,
    ) -> TalosResult<(talos_types::AgentProviderKind, Option<String>)> {
        if let Some((agent_id, retired)) = self.sessions.find_agent_conversation(session_id).await?
        {
            return self
                .validate_reserved_agent_creation(
                    actor,
                    &agent_id,
                    retired,
                    session_id,
                    requested_provider_kind,
                    node_id,
                    project_id,
                    current_directory,
                )
                .await;
        }
        if let Ok(environment) = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await
        {
            match environment
                .list_agent_definitions(crate::access::environment_context(actor))
                .await
            {
                Ok(list) => {
                    if let Some(definition) = list
                        .data
                        .into_iter()
                        .find(|item| item.conversation_session_id.as_deref() == Some(session_id))
                    {
                        return self
                            .validate_reserved_agent_creation(
                                actor,
                                &definition.agent_id,
                                false,
                                session_id,
                                requested_provider_kind,
                                node_id,
                                project_id,
                                current_directory,
                            )
                            .await;
                    }
                }
                Err(error) if error.is_code(talos_error::ErrorCode::ServiceUnavailable) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(provider_kind) = requested_provider_kind else {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Selecting a providerKind is required to create a Session.",
            ));
        };
        Ok((provider_kind, None))
    }

    #[allow(clippy::too_many_arguments)]
    async fn validate_reserved_agent_creation(
        &self,
        actor: &Actor,
        agent_id: &str,
        retired: bool,
        session_id: &str,
        requested_provider_kind: Option<talos_types::AgentProviderKind>,
        node_id: Option<&str>,
        project_id: Option<&str>,
        current_directory: Option<&PathBuf>,
    ) -> TalosResult<(talos_types::AgentProviderKind, Option<String>)> {
        if requested_provider_kind.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session ID is reserved for a dedicated Agent conversation.",
            ));
        }
        if retired {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent has been retired and cannot start new conversations.",
            ));
        }
        if project_id.is_some() || current_directory.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent requires its fixed conversation without a project binding.",
            ));
        }
        if node_id.is_none() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "An explicit Agent requires its Computer binding.",
            ));
        }
        self.access
            .ensure_local_access(actor, node_id.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
            .await?;
        let environment = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let definition = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: agent_id.to_owned(),
                },
            )
            .await?;
        if definition.conversation_session_id.as_deref() != Some(session_id) {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent requires its fixed conversation.",
            ));
        }
        if !definition.enabled {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled for new conversations.",
            ));
        }
        Ok((definition.provider_kind, Some(definition.agent_id)))
    }

    pub(crate) async fn ensure_active_agent_conversation(
        &self,
        actor: &Actor,
        agent_id: &str,
        session_id: &str,
        provider_kind: talos_types::AgentProviderKind,
    ) -> TalosResult<()> {
        if let Some((owner_id, retired)) = self.sessions.find_agent_conversation(session_id).await?
        {
            if retired || owner_id != agent_id {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "This Agent is retired or unavailable for new Turns.",
                ));
            }
        }
        let environment = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let definition = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: agent_id.to_owned(),
                },
            )
            .await?;
        if !definition.enabled {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled for new conversations.",
            ));
        }
        if definition.provider_kind != provider_kind
            || definition.conversation_session_id.as_deref() != Some(session_id)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Agent conversation binding is no longer valid.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn ensure_agent_provider(
        &self,
        actor: &Actor,
        agent_id: &str,
        provider_kind: talos_types::AgentProviderKind,
    ) -> TalosResult<()> {
        let environment = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let info = environment
            .read_agent_definition(
                crate::access::environment_context(actor),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: agent_id.to_owned(),
                },
            )
            .await?;
        if info.provider_kind != provider_kind {
            return Err(TalosError::new(
                talos_error::ErrorCode::PermissionDenied,
                "Agent Session binding does not match request",
            ));
        }
        if !info.enabled {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "This Agent is disabled for new conversations.",
            ));
        }
        if !info.provider_available {
            return Err(TalosError::new(
                talos_error::ErrorCode::ProviderUnavailable,
                "Agent Provider is unavailable on this Computer.",
            ));
        }
        Ok(())
    }
}

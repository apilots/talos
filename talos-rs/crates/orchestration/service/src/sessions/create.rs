use super::CreateSessionParams;
use crate::{Actor, TalosService};
use std::path::PathBuf;
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::{ModelSelection, SessionConf, UserPermissionMode};

/// Request accepted by `TalosService` when a caller needs a session handle.
pub(crate) struct CreateSessionRequest {
    pub provider_kind: Option<talos_types::AgentProviderKind>,
    pub node_id: Option<String>,
    pub session_id: String,
    pub source: talos_types::talos::SessionSource,
    pub model_selection: Option<ModelSelection>,
    pub user_permission_mode: Option<UserPermissionMode>,
    pub project_id: Option<String>,
    pub current_directory: Option<PathBuf>,
}

impl TalosService {
    pub(crate) async fn create_session_record(
        &self,
        actor: &Actor,
        params: CreateSessionRequest,
    ) -> TalosResult<SessionRecord> {
        if let Some(id) = params.project_id.as_deref() {
            self.access.ensure_project_access(actor, id).await?;
        }
        let preferred = params.node_id.as_deref();
        self.access
            .ensure_local_access(actor, preferred.unwrap_or(talos_types::LOCAL_COMPUTER_ID))
            .await?;
        let (provider_kind, bound_agent_id) = self
            .resolve_new_session_ownership(
                actor,
                &params.session_id,
                params.provider_kind,
                preferred,
                params.project_id.as_deref(),
                params.current_directory.as_ref(),
            )
            .await?;
        self.ensure_new_session_eligible(
            actor,
            provider_kind,
            bound_agent_id.as_deref(),
            preferred,
        )
        .await?;
        let environment = self
            .access
            .local_environment(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        let workspace = environment
            .workspace_info(crate::access::environment_context(actor))
            .await?;
        self.sessions
            .create_session(CreateSessionParams {
                session_id: Some(params.session_id),
                source: params.source,
                user_id: actor.user_id.clone(),
                provider_kind,
                bound_agent_id,
                model_selection: params.model_selection,
                conf: params
                    .user_permission_mode
                    .map(|user_permission_mode| SessionConf {
                        user_permission_mode: Some(user_permission_mode),
                        ..Default::default()
                    }),
                workspace_id: workspace.workspace_id,
                project_id: params.project_id,
                current_directory: params.current_directory,
            })
            .await
    }

    pub async fn ensure_new_session_eligible(
        &self,
        actor: &Actor,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(node_id) = target_node_id {
            self.nodes.validate_environment_node(node_id).await?;
        } else {
            self.nodes.ensure_local_computer_available().await?;
        }
        self.turns
            .ensure_session_provider(provider_kind, bound_agent_id)?;
        if let Some(agent_id) = bound_agent_id {
            self.ensure_agent_provider(actor, agent_id, provider_kind)
                .await?;
        }
        Ok(())
    }
}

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

impl super::SessionService {
    // ACP can discover a mandatory thought level only after the first run of a model.
    // Fill only inherited omissions, leaving explicit and native choices to validation.
    pub(super) fn inherited_selection(
        catalog: &talos_types::ModelListResponse,
        mut selection: ModelSelection,
    ) -> ModelSelection {
        if let (None, Some(options)) = (selection.reasoning_effort, &selection.agent_options) {
            let native = catalog.agent_options.iter().any(|o| {
                o.category.as_deref() == Some("thought_level") && options.contains_key(&o.id)
            });
            if !native {
                selection.reasoning_effort = catalog
                    .models
                    .iter()
                    .find(|m| {
                        m.provider == selection.model_ref.provider
                            && m.model.id == selection.model_ref.id
                            && m.reasoning_reset == Some(talos_types::ReasoningReset::Required)
                    })
                    .and_then(|m| m.selection_capabilities.default_reasoning_effort);
            }
        }
        selection
    }

    /// First contact is allowed only for a reserved delivery target.
    pub(crate) async fn delivery_session(
        &self,
        d: &talos_store::work::Delivery,
    ) -> TalosResult<SessionRecord> {
        let kind = if d.work_id.is_some() {
            talos_types::SessionKind::Work
        } else {
            talos_types::SessionKind::Primary
        };
        let env = self
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &d.user_id)
            .await?;
        let ctx = Self::environment_context(&d.user_id, None);
        let definition = env
            .read_agent_definition(
                ctx.clone(),
                agent_protocol::AgentDefinitionReadParams {
                    agent_id: d.recipient.clone(),
                },
            )
            .await?;
        if !definition.enabled
            || definition.agent_id != d.recipient
            || (d.work_id.is_none()
                && definition.conversation_session_id.as_ref() != Some(&d.target_session))
        {
            return Err(talos_error::TalosError::authorization_denied());
        }
        if let Some(record) = self.load_record(&d.target_session).await? {
            if record.bound_agent_id.as_deref() != Some(&d.recipient)
                || record.provider_kind != definition.provider_kind
                || record.user_id != d.user_id
                || record.session_kind != kind
                || record.project_id != d.project_id
            {
                return Err(talos_error::TalosError::authorization_denied());
            }
            return Ok(record);
        }
        let workspace = env.workspace_info(ctx).await?;
        self.create_session_with_tree_identity(
            CreateSessionParams {
                session_id: Some(d.target_session.clone()),
                source: talos_types::talos::SessionSource::system(),
                user_id: d.user_id.clone(),
                provider_kind: definition.provider_kind,
                bound_agent_id: Some(d.recipient.clone()),
                workspace_id: workspace.workspace_id,
                project_id: d.project_id.clone(),
                current_directory: None,
                model_selection: None,
                conf: None,
            },
            talos_types::SessionTreeIdentity::Primary,
            kind,
        )
        .await
    }
}

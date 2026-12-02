use super::{CreateSessionRequest, TalosService};
use crate::Actor;
use talos_agent_api::SessionCreateRequest;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{talos::SessionSource, SessionInfo};

impl TalosService {
    /// Materialize an authorized empty Session without submitting a Turn or input.
    pub async fn create_session(
        &self,
        actor: &Actor,
        source: SessionSource,
        mut request: SessionCreateRequest,
    ) -> TalosResult<SessionInfo> {
        if request.session_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session ID is required.",
            ));
        }
        let managed = self
            .nodes
            .managed_conversation_node(
                actor,
                crate::agent_node::ManagedConversationBinding {
                    session_id: &request.session_id,
                    project_id: request.project_id.as_deref(),
                    node_id: request.node_id.as_deref(),
                },
            )
            .await?;
        let selected = managed
            .or(request.node_id.take())
            .unwrap_or_else(|| "embedded".into());
        let node_id = self.connect_selected_computer(actor, &selected).await?;
        let _ownership = self.turns.pin_session(&request.session_id)?;
        let _admission = self.nodes.acquire_managed_worker(actor, &node_id).await?;
        let record = self
            .access
            .create_session(
                actor,
                CreateSessionRequest {
                    node_id: Some(node_id),
                    session_id: request.session_id,
                    source,
                    model_selection: request.model_selection,
                    user_permission_mode: request.user_permission_mode,
                    project_id: request.project_id,
                    current_directory: request.current_directory,
                },
            )
            .await?;
        self.sessions.session_info(&record).await
    }
}

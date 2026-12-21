//! Authorize direct Session messages and route them to the owning Worker.
use super::{Actor, ServiceResult, TalosError, TalosService};

impl TalosService {
    pub async fn send_session_message(
        &self,
        actor: &Actor,
        request: talos_types::SessionSendRequest,
    ) -> ServiceResult<talos_types::SessionSendResponse> {
        if actor.user_id.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::Unauthenticated,
                "Session send requires an authenticated user.",
            ));
        }
        if request.client_request_id.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Session send requires a request ID.",
            ));
        }
        let target = self
            .access
            .load_session_binding(actor, &request.session_id)
            .await?;
        let node = &target.execution_node_id;
        self.access.ensure_worker_access(actor, node).await?;
        if let talos_types::SessionSendInput::Forward { turn, .. } = &request.input {
            let source = self
                .access
                .load_session_binding(actor, &turn.session_id)
                .await?;
            if source.execution_node_id != *node {
                return Err(TalosError::authorization_denied());
            }
        }
        let _ownership = self.turns.pin_session(&target.id)?;
        let _guard = match self.nodes.acquire_managed_worker(actor, node).await? {
            Some(guard) => guard,
            None => self.execution_gate.for_node(node).read_owned().await,
        };
        let current = self
            .access
            .load_session_binding(actor, &request.session_id)
            .await?;
        if current.execution_node_id != *node {
            return Err(TalosError::authorization_denied());
        }
        self.sessions
            .ensure_execution_supported(&current.id)
            .await?;
        self.sessions
            .ensure_execution_product_binding(&current)
            .await?;
        let current = self.sessions.resolve_settings(current).await?;
        let reply = self.sessions.send_to_worker(&current, request).await?;
        self.turns.observe_worker(&current, u64::MAX);
        Ok(reply)
    }
}

//! Authorize direct Session messages and route them to the execution runtime.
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
        let node = talos_types::LOCAL_COMPUTER_ID;
        self.access.ensure_local_access(actor, node).await?;
        if let talos_types::SessionSendInput::Forward { turn, .. } = &request.input {
            let _source = self
                .access
                .load_session_binding(actor, &turn.session_id)
                .await?;
        }
        let _ownership = self.turns.pin_session(&target.id)?;
        let _guard = self.execution_gate.for_key(node).read_owned().await;
        let current = self
            .access
            .load_session_binding(actor, &request.session_id)
            .await?;
        self.sessions
            .ensure_execution_supported(&current.id)
            .await?;
        let current = self.sessions.resolve_settings(current).await?;
        let reply = self
            .sessions
            .dispatch_session_send(&current, request)
            .await?;
        self.turns.observe_execution(&current, u64::MAX);
        Ok(reply)
    }
}

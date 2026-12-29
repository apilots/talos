//! Authorize direct Session messages and route them to the execution runtime.
use crate::{Actor, ServiceResult, TalosService};
use talos_error::TalosError;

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
        if target.session_kind != talos_types::SessionKind::Standard
            || target.tree_root_session_id.is_some()
        {
            return Err(TalosError::authorization_denied());
        }
        let node = talos_types::LOCAL_COMPUTER_ID;
        self.access.ensure_local_access(actor, node).await?;
        if let talos_types::SessionSendInput::Forward { turn, .. } = &request.input {
            let source = self
                .access
                .load_session_binding(actor, &turn.session_id)
                .await?;
            if source.session_kind != talos_types::SessionKind::Standard
                || source.tree_root_session_id.is_some()
            {
                return Err(TalosError::authorization_denied());
            }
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
            .turns
            .session_send(
                &current,
                request,
                crate::turns::tools::send::SendTarget::Current,
            )
            .await?;
        self.turns.observe_execution(&current, u64::MAX);
        Ok(reply)
    }
}

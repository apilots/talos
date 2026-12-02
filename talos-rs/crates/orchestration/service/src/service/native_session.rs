use super::TalosService;
use crate::Actor;
use talos_agent_api::{AgentNativeSessionResult, NativeSessionRequest};
use talos_error::TalosResult;

impl TalosService {
    /// Route native history and configuration through the Session's authorized execution owner.
    pub async fn manage_native_session(
        &self,
        actor: &Actor,
        request: NativeSessionRequest,
    ) -> TalosResult<AgentNativeSessionResult> {
        let session = self.access.load_session(actor, &request.session_id).await?;
        let _ownership = self.turns.pin_session(&request.session_id)?;
        // Native operations may await activity responses; a node gate here can deadlock
        // behind a queued configuration writer. The Worker atomically reserves maintenance
        // against both Session admission and configuration mutation.
        self.ensure_session_write_allowed(&request.session_id)
            .await?;
        self.access
            .manage_native_session(session, request.command)
            .await
    }
}

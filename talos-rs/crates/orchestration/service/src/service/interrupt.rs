use super::TalosService;
use crate::{Actor, ServiceResult};
use talos_agent_api::{AgentInterruptOutcome, InterruptTurnRequest, InterruptTurnResponse};

impl TalosService {
    pub async fn cancel_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
        turn_id: &str,
    ) -> ServiceResult<AgentInterruptOutcome> {
        let (_activity, session) = self.access.load_session(actor, session_id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;

        self.turns.interrupt_canonical_turn(&session, turn_id).await
    }

    pub async fn interrupt_turn(
        &self,
        actor: &Actor,
        request: InterruptTurnRequest,
    ) -> ServiceResult<InterruptTurnResponse> {
        let identity = request.identity;
        let outcome = self
            .cancel_active_turn(actor, &identity.session_id, &identity.turn_id)
            .await?;
        Ok(InterruptTurnResponse { identity, outcome })
    }
}

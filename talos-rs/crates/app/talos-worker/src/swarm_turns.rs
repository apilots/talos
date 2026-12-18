//! Keep lifecycle reads local. The delegate provides only the ordinary Turn
//! admission, observation refresh and interruption boundary.

use async_trait::async_trait;
use std::sync::Arc;
use talos_agent_api::{ActiveTurnState, AgentInterruptOutcome};
use talos_agent_store::WorkerExecutionStore;
use talos_agent_swarm::{ports::SwarmSession, SwarmActiveTurn, SwarmTurnPort};
use talos_error::TalosResult;
use talos_types::AgentPath;

pub(crate) struct WorkerSwarmTurns {
    pub(crate) execution: Arc<WorkerExecutionStore>,
    pub(crate) admission: Arc<dyn SwarmTurnPort>,
}

#[async_trait]
impl SwarmTurnPort for WorkerSwarmTurns {
    fn validate_depth(&self, path: &AgentPath) -> TalosResult<()> {
        self.admission.validate_depth(path)
    }

    async fn ensure_agent_available(&self, session: &SwarmSession) -> TalosResult<()> {
        self.admission.ensure_agent_available(session).await
    }

    async fn read_active_turn(&self, id: &str) -> TalosResult<Option<SwarmActiveTurn>> {
        Ok(self
            .execution
            .local_active_turn(id)
            .await?
            .map(|(turn_id, action_id)| SwarmActiveTurn {
                turn_id,
                state: if action_id.is_some() {
                    ActiveTurnState::WaitingForInput
                } else {
                    ActiveTurnState::Running
                },
                // Commands that depend on cancellation use refresh_active_turn.
                cancellation_requested: false,
                action_id,
            }))
    }

    async fn refresh_active_turn(
        &self,
        session: &SwarmSession,
    ) -> TalosResult<Option<SwarmActiveTurn>> {
        self.admission.refresh_active_turn(session).await
    }

    async fn settle_pending_if_idle(&self, id: &str) -> TalosResult<()> {
        self.admission.settle_pending_if_idle(id).await
    }

    async fn start_turn(&self, session: &SwarmSession, prompt: String) -> TalosResult<String> {
        self.admission.start_turn(session, prompt).await
    }

    async fn message_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
        message: String,
    ) -> TalosResult<()> {
        self.admission.message_turn(session, turn_id, message).await
    }

    async fn interrupt_turn(
        &self,
        session: &SwarmSession,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        self.admission.interrupt_turn(session, turn_id).await
    }
}

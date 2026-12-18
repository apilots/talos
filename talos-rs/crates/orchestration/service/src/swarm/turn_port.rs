//! Execution capabilities required by Swarm. The runtime consuming this interface
//! makes Swarm decisions; the implementation admits, observes and interrupts Turns.

use async_trait::async_trait;
use talos_agent_api::{ActiveTurnState, AgentInterruptOutcome};
use talos_error::TalosResult;
use talos_store::session::SessionRecord;
use talos_types::AgentPath;

pub(crate) struct SwarmActiveTurn {
    pub turn_id: String,
    pub state: ActiveTurnState,
    pub cancellation_requested: bool,
    pub action_id: Option<String>,
}

#[async_trait]
pub(crate) trait SwarmTurnPort: Send + Sync {
    fn validate_depth(&self, path: &AgentPath) -> TalosResult<()>;
    async fn ensure_agent_available(&self, session: &SessionRecord) -> TalosResult<()>;
    async fn read_active_turn(&self, session_id: &str) -> TalosResult<Option<SwarmActiveTurn>>;
    async fn refresh_active_turn(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<Option<SwarmActiveTurn>>;
    async fn settle_pending_if_idle(&self, session_id: &str) -> TalosResult<()>;
    async fn start_turn(&self, session: &SessionRecord, prompt: String) -> TalosResult<String>;
    async fn message_turn(
        &self,
        session: &SessionRecord,
        turn_id: &str,
        message: String,
    ) -> TalosResult<()>;
    async fn interrupt_turn(
        &self,
        session: &SessionRecord,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome>;
}

use talos_types::AgentTurnRef;
pub use talos_types::SessionHistoryCursor;

/// Worker-owned execution boundary, not an execution record or history aggregate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionExecutionState {
    pub history_cursor: SessionHistoryCursor,
    pub active_turn: Option<AgentTurnRef>,
    pub coordinator_id: Option<String>,
    pub handoff_ready: bool,
}

impl SessionExecutionState {
    pub fn into_idle_cursor(self) -> talos_error::TalosResult<SessionHistoryCursor> {
        if self.active_turn.is_some() {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ActiveTurnRunning,
                "Session has a nonterminal Turn on its Worker.",
            ));
        }
        Ok(self.history_cursor)
    }
}

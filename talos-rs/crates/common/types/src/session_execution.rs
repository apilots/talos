use serde::{Deserialize, Serialize};

/// Completed history position for the immutable Session on its execution runtime.
/// Generation changes when history is cleared. The event sequence is an offset
/// within the completed Turn, never a global log offset or database Timeline cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHistoryCursor {
    pub history_generation: u64,
    pub completed_turn_id: Option<String>,
    pub completed_event_sequence: u64,
}

impl SessionHistoryCursor {
    /// A lost clear response can be retried only before the next completed Turn.
    #[must_use]
    pub fn is_cleared_successor_of(&self, generation: u64) -> bool {
        generation.checked_add(1) == Some(self.history_generation)
            && self.completed_turn_id.is_none()
            && self.completed_event_sequence == 0
    }

    pub fn ensure_matches(&self, expected: &Self) -> talos_error::TalosResult<()> {
        if self != expected {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::EventCursorExpired,
                "Execution maintenance targets another causal history cursor.",
            ));
        }
        Ok(())
    }
}

use serde::{Deserialize, Serialize};

/// Bounded opaque Provider value. May contain sensitive model inputs.
///
/// Only the execution runtime persists and resolves this value; product services and transports never hold it.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentContinuationRef {
    pub opaque_id: String,
}

impl std::fmt::Debug for AgentContinuationRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentContinuationRef")
            .finish_non_exhaustive()
    }
}

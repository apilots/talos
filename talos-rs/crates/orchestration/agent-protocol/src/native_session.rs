use std::path::PathBuf;

use crate::{AgentSessionContext, SessionHistoryCursor};

/// Authorized native management at the Session's pinned Worker.
///
/// The product owner supplies the directory and causal cursor. Native identifiers
/// never replace Talos Session identity or mutate its canonical history.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentNativeSessionParams {
    pub session: AgentSessionContext,
    pub working_directory: Option<PathBuf>,
    pub expected_history_cursor: SessionHistoryCursor,
    pub command: talos_agent_api::AgentNativeSessionCommand,
}

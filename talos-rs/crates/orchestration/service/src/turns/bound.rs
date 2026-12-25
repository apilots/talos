//! Local Session policy for subsequent Turn admission.
use agent_protocol::AgentContext;

/// Authenticated Session policy without a live Turn, credential or journal cursor.
/// The Session gate revokes the handle on replacement or configuration changes.
#[derive(Debug)]
pub(crate) struct BoundSession {
    pub(crate) context: AgentContext,
    pub(crate) peer: String,
    pub(crate) owner: Option<String>,
}

impl BoundSession {
    pub(crate) fn context(&self) -> &AgentContext {
        &self.context
    }
}

//! Local Session policy for subsequent Turn admission.
use agent_protocol::AgentContext;

/// Authenticated Session policy without a live Turn, credential or journal cursor.
/// The Session gate revokes the handle on replacement or configuration changes.
#[derive(Debug)]
pub struct BoundSession {
    pub(crate) context: AgentContext,
    pub peer: String,
}

impl BoundSession {
    pub fn context(&self) -> &AgentContext {
        &self.context
    }
}

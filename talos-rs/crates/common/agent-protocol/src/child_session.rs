//! The existing product directory supplies the identity of pre-migration children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSession {
    pub subagent: talos_types::SubagentRef,
    pub agent_id: String,
    pub model_selection: Option<talos_types::ModelSelection>,
    pub last_activity: u64,
}

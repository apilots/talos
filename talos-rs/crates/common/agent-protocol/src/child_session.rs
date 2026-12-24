//! The existing product directory supplies the identity of pre-migration children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSession {
    pub subagent: talos_types::SubagentRef,
    pub provider_kind: talos_types::AgentProviderKind,
    pub bound_agent_id: Option<String>,
    pub model_selection: Option<talos_types::ModelSelection>,
    pub last_activity: u64,
    pub created_at: u64,
}

/// Execution metadata for the returned public page, in the same order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPage {
    pub page: talos_types::SessionSubagentsResponse,
    pub children: Vec<ChildSession>,
}

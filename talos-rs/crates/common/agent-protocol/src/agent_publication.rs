//! Owner-separated redacted observations carried by the existing node publication owner.
use talos_types::{AgentDefinitionInfo, AgentProviderKind};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentDefinitionObservation {
    pub agent_id: String,
    pub conversation_session_id: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub provider_kind: AgentProviderKind,
    pub provider_available: bool,
    pub definition_revision: u64,
    pub system: bool,
}

impl From<&AgentDefinitionInfo> for AgentDefinitionObservation {
    fn from(value: &AgentDefinitionInfo) -> Self {
        Self {
            agent_id: value.agent_id.clone(),
            conversation_session_id: value.conversation_session_id.clone(),
            name: value.name.clone(),
            enabled: value.enabled,
            provider_kind: value.provider_kind,
            provider_available: value.provider_available,
            definition_revision: value.definition_revision,
            system: value.system,
        }
    }
}

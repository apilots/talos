//! Worker-owned durable definition management; no product metadata or launch secrets.
use talos_types::AgentProviderKind;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentProviderListParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentDefinitionListParams {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionListResult {
    pub data: Vec<crate::AgentDefinitionObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionReadParams {
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionCreateParams {
    pub agent_id: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub provider_kind: AgentProviderKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionUpdateParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
    pub name: String,
    pub enabled: bool,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionDeleteParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
}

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

pub use agent_pb::AgentDefinitionReadParams;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionCreateParams {
    pub agent_id: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub provider_kind: AgentProviderKind,
}

pub use agent_pb::AgentDefinitionUpdateParams;

pub use agent_pb::AgentDefinitionDeleteParams;

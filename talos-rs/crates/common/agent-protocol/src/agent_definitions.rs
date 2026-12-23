//! Execution-owned durable definition management; no product metadata or launch secrets.
use serde::{Deserialize, Serialize};
use talos_types::AgentProviderKind;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionListResult {
    pub data: Vec<crate::AgentDefinitionObservation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionReadParams {
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionCreateParams {
    pub agent_id: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub provider_kind: AgentProviderKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionUpdateParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
    pub name: String,
    pub enabled: bool,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinitionDeleteParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
}

//! Worker-owned durable definition management; no product metadata or launch secrets.
use crate::{AgentFuture, WorkerEnvironmentContext};
use talos_error::TalosResult;
use talos_types::{AgentDefinitionInfo, AgentProviderKind};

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
    pub instructions: String,
    pub provider_kind: AgentProviderKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionUpdateParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinitionDeleteParams {
    pub agent_id: String,
    pub expected_definition_revision: u64,
}

/// Installed by Worker composition; commits YAML and callable publication before acknowledgment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentProviderListParams {}

pub trait WorkerAgentDefinitions: Send + Sync {
    fn providers(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, TalosResult<talos_types::AgentProviderCatalog>>;
    fn list(
        &self,
        context: WorkerEnvironmentContext,
        params: AgentDefinitionListParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionListResult>>;
    fn read(
        &self,
        context: WorkerEnvironmentContext,
        params: AgentDefinitionReadParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>>;
    fn create(
        &self,
        context: WorkerEnvironmentContext,
        params: AgentDefinitionCreateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>>;
    fn update(
        &self,
        context: WorkerEnvironmentContext,
        params: AgentDefinitionUpdateParams,
    ) -> AgentFuture<'_, TalosResult<AgentDefinitionInfo>>;
    fn delete(
        &self,
        context: WorkerEnvironmentContext,
        params: AgentDefinitionDeleteParams,
    ) -> AgentFuture<'_, TalosResult<()>>;
}

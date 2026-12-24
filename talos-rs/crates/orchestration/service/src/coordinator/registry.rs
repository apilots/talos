use std::sync::Arc;

use agent_protocol::{AgentDefinitionObservation, AgentHarness, AgentResult};
use talos_types::AgentProviderKind;

/// Resolve one runtime harness owned by the local execution runtime.
pub type HarnessFactory = Arc<
    dyn Fn(AgentProviderKind, Option<&str>) -> AgentResult<Arc<dyn AgentHarness>> + Send + Sync,
>;

/// Local Agent inventory entry used when no live [`agent_protocol::NodeEnvironment`]
/// backs [`super::Coordinator`] (for example, isolated Coordinator unit tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAgentAvailability {
    pub agent_id: String,
    pub enabled: bool,
    pub provider_available: bool,
}

impl LocalAgentAvailability {
    /// Construct an enabled Agent entry with an available Provider.
    pub fn eligible(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            enabled: true,
            provider_available: true,
        }
    }
}

impl From<&AgentDefinitionObservation> for LocalAgentAvailability {
    fn from(value: &AgentDefinitionObservation) -> Self {
        Self {
            agent_id: value.agent_id.clone(),
            enabled: value.enabled,
            provider_available: value.provider_available,
        }
    }
}

impl From<AgentDefinitionObservation> for LocalAgentAvailability {
    fn from(value: AgentDefinitionObservation) -> Self {
        Self {
            agent_id: value.agent_id,
            enabled: value.enabled,
            provider_available: value.provider_available,
        }
    }
}

/// Local execution Engine handle supplied to [`super::Coordinator`] in production.
#[derive(Clone)]
pub struct LocalExecutionEngine {
    pub engine: crate::execution::ExecutionEngine,
    pub coordinator_id: String,
    pub bind: crate::execution::LocalResourceBinder,
}

/// Local execution dispatch backend supplied to [`super::Coordinator`].
#[derive(Clone)]
pub enum LocalExecutionBackend {
    Engine(Arc<LocalExecutionEngine>),
    Factory(HarnessFactory),
}

/// Local execution dependencies supplied to [`super::Coordinator`] at assembly time.
#[derive(Clone)]
pub struct LocalExecution {
    pub backend: LocalExecutionBackend,
    pub environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    pub agent_inventory: Vec<LocalAgentAvailability>,
}

impl LocalExecution {
    /// Construct a production local execution configuration backed by `ExecutionEngine`.
    pub fn with_engine(
        engine: LocalExecutionEngine,
        environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
        agent_inventory: Vec<LocalAgentAvailability>,
    ) -> Self {
        Self {
            backend: LocalExecutionBackend::Engine(Arc::new(engine)),
            environment,
            agent_inventory,
        }
    }

    /// Construct a local execution configuration backed by a `HarnessFactory`.
    pub fn with_factory(
        harness_factory: HarnessFactory,
        environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
        agent_inventory: Vec<LocalAgentAvailability>,
    ) -> Self {
        Self {
            backend: LocalExecutionBackend::Factory(harness_factory),
            environment,
            agent_inventory,
        }
    }
}

#[derive(Clone)]
pub(crate) enum LocalTarget {
    Engine(Arc<LocalExecutionEngine>),
    Harness(Arc<dyn AgentHarness>),
}

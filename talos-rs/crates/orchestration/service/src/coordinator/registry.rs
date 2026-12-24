use std::collections::HashMap;
use std::sync::Arc;

use agent_protocol::{AgentDefinitionObservation, AgentHarness, AgentResult};
use talos_agent::ProviderInstanceKey;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentProviderKind, LOCAL_COMPUTER_ID};
use tokio::sync::RwLock;

/// Resolve one runtime harness owned by the local execution runtime.
pub type HarnessFactory = Arc<
    dyn Fn(AgentProviderKind, Option<&str>) -> AgentResult<Arc<dyn AgentHarness>> + Send + Sync,
>;

/// Local Agent inventory entry used for new-Session eligibility.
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

#[derive(Clone)]
struct LocalRuntimePort {
    backend: LocalExecutionBackend,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    agent_inventory: Arc<RwLock<HashMap<String, LocalAgentAvailability>>>,
}

/// Single-node Coordinator index of the local execution runtime and its Agent inventory.
/// Agent Harness instances remain owned and created by the local execution runtime.
#[derive(Clone, Default)]
pub(crate) struct AgentRegistry {
    local: Option<LocalRuntimePort>,
}

impl AgentRegistry {
    /// Create an unavailable registry when no local execution runtime was supplied.
    pub(crate) fn unavailable() -> Self {
        Self::default()
    }

    /// Build a registry backed by local execution dependencies supplied at assembly time.
    pub(crate) fn with_local(local: LocalExecution) -> AgentResult<Self> {
        let inventory = validate_agent_inventory(local.agent_inventory)?;
        Ok(Self {
            local: Some(LocalRuntimePort {
                backend: local.backend,
                environment: local.environment,
                agent_inventory: Arc::new(RwLock::new(inventory)),
            }),
        })
    }

    pub(crate) async fn refresh_agent_inventory(
        &self,
        agent_inventory: Vec<LocalAgentAvailability>,
    ) -> AgentResult<()> {
        let inventory = validate_agent_inventory(agent_inventory)?;
        let local = self.local.as_ref().ok_or_else(execution_unavailable)?;
        *local.agent_inventory.write().await = inventory;
        Ok(())
    }

    pub(crate) fn ensure_environment_available(&self, node_id: &str) -> TalosResult<()> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(execution_unavailable());
        }
        self.local
            .as_ref()
            .and_then(|local| local.environment.as_ref())
            .map(|_| ())
            .ok_or_else(execution_unavailable)
    }

    pub(crate) fn environment(
        &self,
        node_id: &str,
    ) -> AgentResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(execution_unavailable());
        }
        self.local
            .as_ref()
            .and_then(|local| local.environment.clone())
            .ok_or_else(execution_unavailable)
    }

    /// Resolve the local execution target (direct `ExecutionEngine` or mock `AgentHarness`).
    pub(crate) fn target(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> AgentResult<LocalTarget> {
        let local = self.local.as_ref().ok_or_else(execution_unavailable)?;
        match &local.backend {
            LocalExecutionBackend::Engine(engine) => Ok(LocalTarget::Engine(engine.clone())),
            LocalExecutionBackend::Factory(factory) => {
                (factory)(provider_kind, bound_agent_id).map(LocalTarget::Harness)
            }
        }
    }

    pub(crate) fn session_gate(&self) -> Option<crate::turn::session_gate::SessionGate> {
        match &self.local.as_ref()?.backend {
            LocalExecutionBackend::Engine(engine) => Some(engine.engine.session_gate()),
            LocalExecutionBackend::Factory(_) => None,
        }
    }

    /// Resolve a Harness through the local execution endpoint without consulting new-Session eligibility.
    pub(crate) fn harness(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> AgentResult<Arc<dyn AgentHarness>> {
        let local = self.local.as_ref().ok_or_else(execution_unavailable)?;
        match &local.backend {
            LocalExecutionBackend::Engine(engine) => engine.engine.harness(
                &ProviderInstanceKey::for_session(provider_kind, bound_agent_id),
            ),
            LocalExecutionBackend::Factory(factory) => (factory)(provider_kind, bound_agent_id),
        }
    }

    /// Verify that the local execution runtime is available and that the requested
    /// provider or bound Agent is enabled/available for starting a new conversation.
    pub(crate) async fn ensure_new_session_eligible(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
    ) -> AgentResult<()> {
        let local = self.local.as_ref().ok_or_else(execution_unavailable)?;
        match bound_agent_id {
            None => match &local.backend {
                LocalExecutionBackend::Engine(engine) => engine
                    .engine
                    .harness(&ProviderInstanceKey::Shared(provider_kind))
                    .map(|_| ()),
                LocalExecutionBackend::Factory(factory) => {
                    (factory)(provider_kind, None).map(|_| ())
                }
            },
            Some(agent_id) => {
                if agent_id.trim().is_empty() {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Agent ID cannot be empty",
                    ));
                }
                let inventory = local.agent_inventory.read().await;
                let entry = inventory.get(agent_id).ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ResourceNotFound,
                        format!("Agent '{agent_id}' is not available for new conversations"),
                    )
                })?;
                if !entry.enabled {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "This Agent is disabled for new conversations.",
                    ));
                }
                if !entry.provider_available {
                    return Err(TalosError::new(
                        ErrorCode::ProviderUnavailable,
                        "Agent Provider is unavailable on this Computer.",
                    ));
                }
                Ok(())
            }
        }
    }
}

fn validate_agent_inventory(
    agent_inventory: Vec<LocalAgentAvailability>,
) -> AgentResult<HashMap<String, LocalAgentAvailability>> {
    let mut map = HashMap::with_capacity(agent_inventory.len());
    for entry in agent_inventory {
        if entry.agent_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "inventory agent ids cannot be empty",
            ));
        }
        map.insert(entry.agent_id.clone(), entry);
    }
    Ok(map)
}

fn execution_unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Execution runtime is unavailable",
    )
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;

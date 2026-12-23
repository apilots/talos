use std::collections::HashSet;
use std::sync::Arc;

use agent_protocol::{AgentHarness, AgentResult};
use talos_error::TalosError;
use talos_types::LOCAL_COMPUTER_ID;
use tokio::sync::RwLock;

/// Resolve one Agent endpoint owned by the local Worker.
pub type HarnessFactory = Arc<dyn Fn(&str) -> AgentResult<Arc<dyn AgentHarness>> + Send + Sync>;

#[derive(Clone)]
struct WorkerRegistration {
    harness_factory: HarnessFactory,
    environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
    deployment_ids: HashSet<String>,
}

/// Single-node Coordinator index of the local Worker endpoint and its deployment hints.
/// Agent Harness instances remain owned and created by the Worker.
#[derive(Clone, Default)]
pub(crate) struct HarnessRegistry {
    worker: Arc<RwLock<Option<WorkerRegistration>>>,
}

impl HarnessRegistry {
    /// Create an empty Worker index.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Publish the local Computer endpoint and its advertised Agent ids as selection hints.
    pub(crate) async fn register_node(
        &self,
        node_id: String,
        harness_factory: HarnessFactory,
        environment: Option<Arc<dyn agent_protocol::NodeEnvironment>>,
        agent_ids: Vec<String>,
    ) -> AgentResult<()> {
        if node_id.trim().is_empty() || node_id != LOCAL_COMPUTER_ID {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Only the local Computer can be registered",
            ));
        }
        let deployment_ids = validate_agent_ids(agent_ids)?;
        *self.worker.write().await = Some(WorkerRegistration {
            harness_factory,
            environment,
            deployment_ids,
        });
        Ok(())
    }

    pub(crate) async fn update_deployments(
        &self,
        node_id: &str,
        agent_ids: Vec<String>,
    ) -> AgentResult<()> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(worker_unavailable());
        }
        let deployment_ids = validate_agent_ids(agent_ids)?;
        let mut guard = self.worker.write().await;
        let worker = guard.as_mut().ok_or_else(worker_unavailable)?;
        worker.deployment_ids = deployment_ids;
        Ok(())
    }

    pub(crate) async fn environment(
        &self,
        node_id: &str,
    ) -> AgentResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(worker_unavailable());
        }
        self.worker
            .read()
            .await
            .as_ref()
            .and_then(|worker| worker.environment.clone())
            .ok_or_else(worker_unavailable)
    }

    /// Resolve a Harness through the local Worker endpoint without consulting deployment hints.
    pub(crate) async fn get(
        &self,
        node_id: &str,
        agent_id: &str,
    ) -> AgentResult<Arc<dyn AgentHarness>> {
        if node_id != LOCAL_COMPUTER_ID {
            return Err(worker_unavailable());
        }
        let factory = self
            .worker
            .read()
            .await
            .as_ref()
            .map(|worker| worker.harness_factory.clone())
            .ok_or_else(worker_unavailable)?;
        factory(agent_id)
    }

    pub(crate) async fn contains_agent(&self, agent_id: &str) -> bool {
        self.worker
            .read()
            .await
            .as_ref()
            .is_some_and(|worker| worker.deployment_ids.contains(agent_id))
    }
}

fn validate_agent_ids(agent_ids: Vec<String>) -> AgentResult<HashSet<String>> {
    if agent_ids.iter().any(|agent_id| agent_id.trim().is_empty()) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "deployment agent ids cannot be empty",
        ));
    }
    Ok(agent_ids.into_iter().collect())
}

fn worker_unavailable() -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ServiceUnavailable,
        "Worker endpoint is unavailable",
    )
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;

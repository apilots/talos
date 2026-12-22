use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use agent_protocol::{AgentHarness, AgentResult};
use talos_error::TalosError;
use tokio::sync::RwLock;

pub(crate) const EMBEDDED_NODE_ID: &str = "embedded";

/// Resolve one Agent endpoint owned by a registered Worker.
pub type WorkerHarnessFactory =
    Arc<dyn Fn(&str) -> AgentResult<Arc<dyn AgentHarness>> + Send + Sync>;

#[derive(Clone)]
struct WorkerRegistration {
    harness_factory: WorkerHarnessFactory,
    environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
    deployment_ids: HashSet<String>,
}

/// Coordinator index of registered Worker endpoints and their lightweight deployment hints.
/// Agent Harness instances remain owned and created by each Worker.
#[derive(Clone, Default)]
pub(crate) struct WorkerRegistry {
    workers: Arc<RwLock<HashMap<String, WorkerRegistration>>>,
}

impl WorkerRegistry {
    /// Create an empty Worker index.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Publish one Worker endpoint and its advertised Agent ids as selection hints.
    pub(crate) async fn register_worker(
        &self,
        node_id: String,
        harness_factory: WorkerHarnessFactory,
        environment: Option<Arc<dyn agent_protocol::WorkerEnvironment>>,
        deployments: Vec<agent_protocol::Deployment>,
    ) -> AgentResult<()> {
        if node_id.trim().is_empty() {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "node_id cannot be empty",
            ));
        }
        let deployment_ids = deployment_ids(&deployments)?;
        self.workers.write().await.insert(
            node_id,
            WorkerRegistration {
                harness_factory,
                environment,
                deployment_ids,
            },
        );
        Ok(())
    }

    pub(crate) async fn unregister_node(&self, node_id: &str) {
        self.workers.write().await.remove(node_id);
    }

    pub(crate) async fn update_deployments(
        &self,
        node_id: &str,
        deployments: Vec<agent_protocol::Deployment>,
    ) -> AgentResult<()> {
        let deployment_ids = deployment_ids(&deployments)?;
        let mut workers = self.workers.write().await;
        let worker = workers.get_mut(node_id).ok_or_else(worker_unavailable)?;
        worker.deployment_ids = deployment_ids;
        Ok(())
    }

    pub(crate) async fn environment(
        &self,
        node_id: &str,
    ) -> AgentResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.workers
            .read()
            .await
            .get(node_id)
            .and_then(|worker| worker.environment.clone())
            .ok_or_else(worker_unavailable)
    }

    /// Resolve a Harness through the Worker endpoint without consulting deployment hints.
    pub(crate) async fn get(
        &self,
        node_id: &str,
        agent_id: &str,
    ) -> AgentResult<Arc<dyn AgentHarness>> {
        let factory = self
            .workers
            .read()
            .await
            .get(node_id)
            .map(|worker| worker.harness_factory.clone())
            .ok_or_else(worker_unavailable)?;
        factory(agent_id)
    }

    pub(crate) async fn contains_agent(&self, agent_id: &str) -> bool {
        self.workers
            .read()
            .await
            .values()
            .any(|worker| worker.deployment_ids.contains(agent_id))
    }

    pub(crate) async fn nodes_for_agent(&self, agent_id: &str) -> Vec<String> {
        let workers = self.workers.read().await;
        let mut nodes = workers
            .iter()
            .filter(|(_, worker)| worker.deployment_ids.contains(agent_id))
            .map(|(node_id, _)| node_id.clone())
            .collect::<Vec<_>>();
        nodes.sort();
        nodes
    }
}

fn deployment_ids(deployments: &[agent_protocol::Deployment]) -> AgentResult<HashSet<String>> {
    if deployments
        .iter()
        .any(|deployment| deployment.agent_id.trim().is_empty())
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "deployment agent ids cannot be empty",
        ));
    }
    Ok(deployments
        .iter()
        .map(|deployment| deployment.agent_id.clone())
        .collect())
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

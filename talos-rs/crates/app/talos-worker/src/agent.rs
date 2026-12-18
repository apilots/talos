//! Worker Agent API backed by the same admission and execution contracts as RPC.
pub use crate::definitions::AgentDefinitions;
use crate::WorkerRpcHost;
use agent_protocol::NodeAuth;
use std::sync::Arc;
pub use talos_agent::AgentRouter;
use talos_error::TalosResult;

impl crate::TalosWorker {
    pub(crate) fn agent_definitions(&self) -> AgentDefinitions {
        self.agents.clone()
    }

    pub fn local_harness(
        &self,
        host: &WorkerRpcHost,
        agent_id: &str,
        auth: &NodeAuth,
        coordinator_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.ensure_execution_host(host)?;
        host.local_harness(agent_id, auth, coordinator_id)
    }

    pub fn local_environment(
        &self,
        host: &WorkerRpcHost,
        auth: NodeAuth,
    ) -> TalosResult<Arc<dyn agent_protocol::WorkerEnvironment>> {
        self.ensure_execution_host(host)?;
        host.execution.local_environment(auth)
    }
}

impl WorkerRpcHost {
    /// Open a Harness through this host's private in-process execution boundary.
    pub fn local_harness(
        &self,
        agent_id: &str,
        auth: &NodeAuth,
        coordinator_id: &str,
    ) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.execution.local_harness(
            agent_id.to_owned(),
            auth.clone(),
            coordinator_id.to_owned(),
            self.local_resources(),
        )
    }
}

//! Worker Agent API backed by the same admission and execution contracts as RPC.
pub mod automation;
pub(crate) mod execution_history;
pub(crate) mod memory_reflection;
pub mod message_queue;
pub mod session;
pub(crate) mod session_title;
pub(crate) mod session_tool;
pub(crate) mod subagent;
pub use crate::worker::manager::definitions::AgentDefinitions;
use crate::worker::WorkerRpcHost;
use agent_protocol::NodeAuth;
use std::sync::Arc;
pub use talos_agent::AgentRouter;
use talos_error::TalosResult;

impl crate::worker::TalosWorker {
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
        host.execution.local_harness(
            agent_id.to_owned(),
            auth.clone(),
            coordinator_id.to_owned(),
            host.local_resources(),
        )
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

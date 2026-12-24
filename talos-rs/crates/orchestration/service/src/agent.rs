//! Local Agent execution API backed by the same admission and execution contracts as RPC.
pub mod automation;
pub(crate) mod execution_history;
pub(crate) mod memory_reflection;
pub mod message_queue;
pub mod session;
pub(crate) mod session_title;
pub(crate) mod session_tool;
pub(crate) mod subagent;
pub use crate::manager::definitions::AgentDefinitions;
use crate::runtime::ExecutionHost;
use std::sync::Arc;
pub use talos_agent::AgentRouter;
use talos_error::TalosResult;

impl crate::runtime::ExecutionRuntime {
    pub(crate) fn agent_definitions(&self) -> AgentDefinitions {
        self.agents.clone()
    }

    pub fn local_execution_engine(
        &self,
        host: &ExecutionHost,
        coordinator_id: &str,
    ) -> TalosResult<crate::coordinator::LocalExecutionEngine> {
        self.ensure_execution_host(host)?;
        host.execution.ensure_active()?;
        Ok(crate::coordinator::LocalExecutionEngine {
            engine: host.execution.clone(),
            coordinator_id: coordinator_id.to_owned(),
            bind: host.local_resources(),
        })
    }

    pub fn local_environment(
        &self,
        host: &ExecutionHost,
    ) -> TalosResult<Arc<dyn agent_protocol::NodeEnvironment>> {
        self.ensure_execution_host(host)?;
        host.execution.local_environment()
    }
}

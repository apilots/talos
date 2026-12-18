//! The physical Worker owns the Swarm runtime and binds tool calls directly to it.

use std::sync::Arc;

use talos_agent_swarm::{ports::SwarmRuntimePorts, SwarmService};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_tools::{SwarmControl, SwarmControlFuture, SwarmToolRole};
use talos_types::SwarmToolRequest;

use crate::TalosWorker;

impl TalosWorker {
    pub async fn initialize_swarm(
        &self,
        ports: SwarmRuntimePorts,
    ) -> TalosResult<Arc<SwarmService>> {
        let node_id = self
            .execution_boundary
            .lock()
            .expect("Worker boundary lock")
            .as_ref()
            .map(|boundary| boundary.node_id.clone())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker execution boundary is not initialized.",
                )
            })?;
        self.swarm
            .get_or_try_init(|| async {
                let store = self.open_swarm_store().await?;
                SwarmService::new_executing(store, node_id, ports)
            })
            .await
            .cloned()
    }

    pub(crate) async fn stop_swarm(&self) {
        if let Some(swarm) = self.swarm.get() {
            swarm.shutdown().await;
        }
    }

    pub fn swarm_control(&self) -> Option<Arc<dyn SwarmControl>> {
        self.swarm
            .get()
            .map(|swarm| Arc::new(WorkerSwarmControl(Arc::downgrade(swarm))) as _)
    }
}

struct WorkerSwarmControl(std::sync::Weak<SwarmService>);

impl SwarmControl for WorkerSwarmControl {
    fn execute(&self, request: SwarmToolRequest) -> SwarmControlFuture<'_> {
        Box::pin(async move {
            let swarm = self.0.upgrade().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Worker Swarm runtime has stopped.",
                )
            })?;
            swarm.execute_tool(request).await
        })
    }

    fn session_role<'a>(&'a self, session_id: &'a str) -> SwarmControlFuture<'a, SwarmToolRole> {
        Box::pin(async move {
            match self.0.upgrade() {
                Some(swarm) => swarm.tool_role(session_id).await,
                None => Ok(SwarmToolRole::Hidden),
            }
        })
    }
}

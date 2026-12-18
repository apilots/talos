//! The physical Worker owns the Swarm runtime and binds tool calls directly to it.

use std::sync::Arc;

use async_trait::async_trait;
use talos_agent_api::{AgentEvent, TimelineSystemNotice};
use talos_agent_store::WorkerExecutionStore;
use talos_agent_swarm::{
    ports::{SwarmRuntimePorts, SwarmTimelinePort},
    SwarmService,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_tools::{SwarmControl, SwarmControlFuture, SwarmToolRole};
use talos_types::SwarmToolRequest;

#[path = "swarm_turns.rs"]
mod turns;
use crate::TalosWorker;

pub(crate) type SwarmRuntimeSlot = tokio::sync::OnceCell<Arc<SwarmService>>;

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
                start_worker_swarm(self.execution_store.clone(), store, node_id, ports)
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
        tool_control(&self.swarm)
    }
}

// The Worker and port-level integration fixtures share the same local lifecycle wiring.
pub fn start_worker_swarm(
    execution: Arc<WorkerExecutionStore>,
    store: Arc<talos_agent_store::swarm::SwarmStore>,
    node_id: String,
    mut ports: SwarmRuntimePorts,
) -> TalosResult<Arc<SwarmService>> {
    ports.timeline = Arc::new(WorkerSwarmTimeline {
        execution: execution.clone(),
        projection: ports.timeline,
    });
    ports.turns = Arc::new(turns::WorkerSwarmTurns {
        execution: execution.clone(),
        admission: ports.turns,
    });
    let runtime = SwarmService::new_executing(store, node_id, ports)?;
    let listener = Arc::downgrade(&runtime);
    if !execution.observe_turn_changes(move || {
        if let Some(runtime) = listener.upgrade() {
            runtime.wake();
        }
    }) {
        return Err(TalosError::internal(
            "Worker Turn observer already registered.",
        ));
    }
    Ok(runtime)
}

pub(crate) fn tool_control(slot: &SwarmRuntimeSlot) -> Option<Arc<dyn SwarmControl>> {
    slot.get()
        .map(|swarm| Arc::new(WorkerSwarmControl(Arc::downgrade(swarm))) as _)
}

/// Read execution facts from the local journal. The product adapter is only
/// needed to publish the public card, not to tell the Worker what ran.
struct WorkerSwarmTimeline {
    execution: Arc<WorkerExecutionStore>,
    projection: Arc<dyn SwarmTimelinePort>,
}

#[async_trait]
impl SwarmTimelinePort for WorkerSwarmTimeline {
    async fn get_latest_terminal_event(&self, id: &str) -> TalosResult<Option<AgentEvent>> {
        Ok(self
            .execution
            .terminal_events(id, None, 1)
            .await?
            .pop()
            .map(|(_, event)| event))
    }

    async fn publish_notice(&self, notice: TimelineSystemNotice) -> TalosResult<()> {
        self.projection.publish_notice(notice).await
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

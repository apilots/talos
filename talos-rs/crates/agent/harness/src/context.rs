use std::sync::Arc;
use talos_error::TalosResult;
/// Sessions and Turns must observe the same local lease owner and peer identity.
pub struct SessionExecutionOwnership {
    pub owner: Option<talos_run_control::SessionOwner>,
    pub peer_id: Option<String>,
}

pub type ResourceGuardFuture = agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>;
pub type LocalResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture + Send + Sync>;
pub type QueueResourceBinder =
    Arc<dyn Fn(&agent_protocol::AgentSessionContext, &str) -> ResourceGuardFuture + Send + Sync>;
pub type TurnBeforeCommit = Box<
    dyn FnOnce(
            &agent_protocol::AgentContext,
            &str,
        ) -> agent_protocol::AgentFuture<'static, TalosResult<Box<dyn Send>>>
        + Send,
>;
pub type MaintenanceBeforeCommit = agent_protocol::AgentFuture<'static, TalosResult<()>>;

#[cfg(any(test, feature = "test-support"))]
pub type BeforeGateReleaseHook = Arc<
    dyn Fn(&talos_types::AgentTurnRef) -> agent_protocol::AgentFuture<'static, ()> + Send + Sync,
>;

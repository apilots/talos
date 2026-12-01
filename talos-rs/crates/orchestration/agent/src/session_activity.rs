use std::sync::Arc;

use talos_agent_api::{AgentSessionActivity, AgentSessionActivityEvent};

use crate::{AgentFuture, AgentResult};

/// Session-lifetime publication into the owning Worker's authorized execution journal.
#[derive(Clone)]
pub struct AgentSessionActivitySink {
    publish: Arc<
        dyn Fn(AgentSessionActivity) -> AgentFuture<'static, AgentResult<AgentSessionActivityEvent>>
            + Send
            + Sync,
    >,
}

impl AgentSessionActivitySink {
    pub(crate) fn new(
        publish: impl Fn(AgentSessionActivity) -> AgentFuture<'static, AgentResult<AgentSessionActivityEvent>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            publish: Arc::new(publish),
        }
    }

    /// Persist a complete provider-neutral activity snapshot before acknowledging it.
    pub async fn record(
        &self,
        activity: AgentSessionActivity,
    ) -> AgentResult<AgentSessionActivityEvent> {
        (self.publish)(activity).await
    }
}

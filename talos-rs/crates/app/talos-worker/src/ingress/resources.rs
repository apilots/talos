//! Concrete tool integration for the shared authenticated resource client.
use agent_client::AgentSessionDataClient;
use talos_tools::{AutomationControl, AutomationControlFuture};

/// Adapts the existing resource client to interfaces consumed by Worker execution.
#[derive(Clone)]
pub struct WorkerSessionResources {
    client: AgentSessionDataClient,
}

impl WorkerSessionResources {
    pub fn new(client: AgentSessionDataClient) -> Self {
        Self { client }
    }
}

impl AutomationControl for WorkerSessionResources {
    fn execute(&self, request: talos_types::AutomationModelRequest) -> AutomationControlFuture<'_> {
        Box::pin(self.client.execute_automation(request))
    }
}

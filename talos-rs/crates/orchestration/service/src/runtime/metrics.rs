//! Worker observations used by embedded hosts and remote registration.
use agent_protocol::Deployment;

impl crate::runtime::ExecutionRuntime {
    pub fn deployment_updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.agents.updates()
    }

    pub fn system_info(&self) -> &talos_types::NodeSystemInfo {
        &self.system_info
    }

    pub fn deployments(&self) -> Vec<Deployment> {
        self.harnesses()
            .iter()
            .map(|(agent_id, _)| Deployment {
                agent_id: agent_id.clone(),
            })
            .collect()
    }
}

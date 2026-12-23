//! Worker observations used by embedded hosts and remote registration.

impl crate::runtime::ExecutionRuntime {
    pub fn deployment_updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.agents.updates()
    }

    pub fn system_info(&self) -> &talos_types::NodeSystemInfo {
        &self.system_info
    }

    pub fn deployments(&self) -> Vec<String> {
        self.harnesses()
            .into_iter()
            .map(|(agent_id, _)| agent_id)
            .collect()
    }
}

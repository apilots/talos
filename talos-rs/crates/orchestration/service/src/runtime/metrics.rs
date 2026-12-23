//! Local Agent inventory and host info exposed to embedded and standalone runtimes.

impl crate::runtime::ExecutionRuntime {
    pub fn agent_inventory_updates(&self) -> tokio::sync::watch::Receiver<()> {
        self.agents.updates()
    }

    pub fn system_info(&self) -> &talos_types::NodeSystemInfo {
        &self.system_info
    }

    pub fn agent_inventory(&self) -> Vec<agent_protocol::AgentDefinitionObservation> {
        self.agents.definition_observations()
    }
}

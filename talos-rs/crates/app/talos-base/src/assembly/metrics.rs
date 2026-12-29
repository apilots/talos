//! Local Agent inventory and host info exposed to Server and Desktop runtimes.

impl crate::assembly::ExecutionRuntime {
    pub fn system_info(&self) -> &talos_types::NodeSystemInfo {
        &self.system_info
    }
}

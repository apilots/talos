#[allow(clippy::module_inception)]
mod coordinator;
mod registry;
mod r#trait;

#[cfg(test)]
mod test_support;

pub use coordinator::Coordinator;
pub use r#trait::AgentCoordinator;
pub(crate) use registry::{AgentRegistry, LocalTarget};
pub use registry::{
    HarnessFactory, LocalAgentAvailability, LocalExecution, LocalExecutionBackend,
    LocalExecutionEngine,
};

// Re-export commonly used items
pub mod prelude {
    pub use super::{AgentCoordinator, Coordinator};
}

pub use agent_protocol::{EnvironmentContext, NodeEnvironment};

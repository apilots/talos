//! Worker ingress shared by local and network entrypoints.
mod execution;
mod execution_connection;
mod resources;
mod runner;

pub use execution::rpc::{AgentHarnessRpcAdapter, AgentInvocationResourceBinder};
pub(crate) use execution::QueueResourceBinder;
pub use execution::{LocalResourceBinder, WorkerExecution};
pub use execution_connection::run_execution_connection;
pub use resources::WorkerSessionResources;
pub use runner::{AgentNodeLeaseObserver, AgentNodeLeaseUpdate, AgentNodeRunner};

#[cfg(test)]
mod rpc_tests;

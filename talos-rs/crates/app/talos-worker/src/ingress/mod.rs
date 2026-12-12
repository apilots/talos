//! Worker ingress shared by local and network entrypoints.
mod execution_connection;
mod resources;
mod rpc;
mod runner;

pub use execution_connection::run_execution_connection;
pub use resources::WorkerSessionResources;
pub use rpc::{AgentHarnessRpcAdapter, AgentInvocationResourceBinder};
pub use runner::{AgentNodeLeaseObserver, AgentNodeLeaseUpdate, AgentNodeRunner};

#[cfg(test)]
use agent_protocol::AgentResult;
#[cfg(test)]
use talos_agent as agent;
#[cfg(test)]
use talos_error::TalosError;
#[cfg(test)]
#[path = "rpc_connect_tests.rs"]
mod rpc_connect_tests;
#[cfg(test)]
#[path = "rpc_tests.rs"]
mod rpc_tests;
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../../agent/harness/tests/support/mod.rs"]
mod test_support;

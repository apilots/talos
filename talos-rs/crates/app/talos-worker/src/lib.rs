//! Shared Talos Agent execution runtime.
//!
//! Control-plane, Desktop and standalone hosts compose this same runtime.
//! Network hosts expose the same Harnesses through the authenticated registered transport.

pub mod agent;
mod browser_host;
mod builtin_model;
pub mod config;
mod delivery_resource_binding;
mod execution_history;
mod ingress;
pub mod manager;
mod mcp;
mod memory_reflection;
pub mod metrics;
mod output_logs;
mod provider;
#[cfg(feature = "acp-provisioning")]
mod provisioning;
mod registration;
mod resource_binding;
mod resource_tools;
mod rpc_host;
#[cfg(feature = "test-support")]
pub use ingress::WorkerExecution;
pub use ingress::{
    run_execution_connection, AgentHarnessRpcAdapter, AgentNodeLeaseObserver, AgentNodeLeaseUpdate,
    AgentNodeRunner,
};
mod runtime;
mod session_title;
mod standalone;
mod startup;
pub mod workspace;
pub use startup::WorkerManagement;
use startup::WorkerStartup;

#[cfg(feature = "test-support")]
pub use mcp::prepare as prepare_mcp;
pub(crate) use provider::create_llm_provider;
pub use registration::RegisteredWorker;
pub use rpc_host::WorkerRpcHost;
pub use runtime::{TalosWorker, TalosWorkerResources};
pub use standalone::{run as run_standalone, setup_standalone};

pub use talos_browser::run_stdio as run_browser_mcp;

mod configured_provider;

mod session_delivery;
pub use session_delivery::{WorkerAdmitDeliveryOutcome, WorkerAdmitDeliveryRequest};
mod session_delivery_client;
mod session_delivery_drain;
mod session_tool;
mod worktree;

mod definition_factory;
mod definitions;

#[cfg(test)]
#[path = "harness_replay_tests.rs"]
mod harness_replay_tests;

#[cfg(test)]
mod test_support;

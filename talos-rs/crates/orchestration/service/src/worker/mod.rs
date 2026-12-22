//! Shared Talos Agent in-process execution runtime.

pub mod agent;
mod browser_host;
mod builtin_model;
pub mod config;
mod ingress;
pub mod manager;
mod mcp;
pub mod metrics;
mod output_logs;
mod provider;
#[cfg(feature = "acp-provisioning")]
mod provisioning;
mod resource_binding;
mod resource_tools;
mod rpc_host;
#[cfg(any(test, feature = "test-support"))]
pub use ingress::WorkerExecution;
mod runtime;
mod startup;
pub mod workspace;
pub use startup::WorkerManagement;
use startup::WorkerStartup;

#[cfg(any(test, feature = "test-support"))]
pub use mcp::prepare as prepare_mcp;
pub(crate) use provider::create_llm_provider;
pub use rpc_host::WorkerRpcHost;
pub use runtime::{TalosWorker, TalosWorkerResources};

pub use talos_browser::run_stdio as run_browser_mcp;

mod configured_provider;

mod definition_factory;

#[cfg(test)]
#[path = "harness_replay_tests.rs"]
mod harness_replay_tests;

#[cfg(test)]
mod test_support;

//! Shared Talos Agent in-process execution runtime.

mod browser_host;
pub(crate) mod builtin_model;
pub(crate) mod environment;
pub(crate) mod host;
pub(crate) mod mcp;
mod metrics;
mod output_logs;
mod provider;
#[cfg(feature = "acp-provisioning")]
pub(crate) mod provisioning;
pub(crate) mod resource_binding;
mod resource_tools;
#[allow(clippy::module_inception)]
mod runtime;
mod startup;
pub use startup::ExecutionManagement;
pub(crate) use startup::ExecutionStartup;

pub use host::ExecutionHost;
#[cfg(any(test, feature = "test-support"))]
pub use mcp::prepare as prepare_mcp;
pub(crate) use provider::create_llm_provider;
pub use runtime::{ExecutionRuntime, SessionResources};

pub use talos_browser::run_stdio as run_browser_mcp;

mod configured_provider;

pub(crate) mod definition_factory;

#[cfg(test)]
#[path = "harness_replay_tests.rs"]
mod harness_replay_tests;

#[cfg(test)]
pub(crate) mod test_support;

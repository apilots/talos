//! Application-level host assembly, concrete Provider factories, and lifecycle control.

#[cfg(any(feature = "acp-provisioning", feature = "acp-antigravity", test))]
mod binding;
mod config_reload;
mod factory;
mod hooks;
pub(crate) mod host;
mod live_config;
mod metrics;
#[cfg(feature = "acp-provisioning")]
mod provisioning;
pub(crate) mod runtime;
pub(crate) mod startup;

pub use host::ExecutionHost;
pub use runtime::{ExecutionRuntime, LlmProviderFactory, SessionResources};
pub use startup::ExecutionManagement;
pub(crate) use startup::ExecutionStartup;

#[cfg(test)]
mod runtime_tests;

#[cfg(test)]
mod definitions_acp_tests;

#[cfg(test)]
mod acp_tests;

#[cfg(test)]
mod harness_replay_tests;

#[cfg(test)]
mod history_budget_tests;

#[cfg(test)]
mod kernel_provider_persistence_tests;

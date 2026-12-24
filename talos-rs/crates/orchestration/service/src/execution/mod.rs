//! Execution ingress for in-process local runtime.
mod engine;

#[cfg(test)]
pub(crate) use engine::BeforeGateReleaseHook;
pub(crate) use engine::QueueResourceBinder;
pub use engine::{ExecutionEngine, LocalResourceBinder};

#[cfg(test)]
mod acp_tests;

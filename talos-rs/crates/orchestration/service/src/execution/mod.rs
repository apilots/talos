//! Execution ingress for in-process local runtime.
mod engine;

pub(crate) use engine::QueueResourceBinder;
pub use engine::{ExecutionEngine, LocalResourceBinder};

#[cfg(test)]
mod acp_tests;

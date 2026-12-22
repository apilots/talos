//! Worker ingress for in-process local execution.
mod engine;

pub(crate) use engine::QueueResourceBinder;
pub use engine::{ExecutionEngine, LocalResourceBinder};

#[cfg(test)]
mod acp_tests;

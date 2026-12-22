//! Worker ingress for in-process local execution.
mod execution;

pub(crate) use execution::QueueResourceBinder;
pub use execution::{LocalResourceBinder, WorkerExecution};

#[cfg(test)]
mod acp_tests;

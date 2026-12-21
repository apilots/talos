mod retention;

pub use retention::ProfileUsageRetention;

#[cfg(test)]
#[path = "retention_tests.rs"]
mod retention_tests;

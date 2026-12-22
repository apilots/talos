mod store;
mod types;

pub use store::{ProjectStore, SqliteProjectStore};
pub use types::ProjectRecord;

#[cfg(test)]
#[path = "affinity_tests.rs"]
mod affinity_tests;

//! Durable file resources owned by the local execution Manager.
mod artifact;
#[cfg(test)]
mod artifact_tests;
mod catalog;
mod cursor;

mod reader;
mod service;
mod upload;
mod validation;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use opendal::Operator;
use talos_config::FileStorageLimits;
use talos_store::file::FileStore;

pub use agent_protocol::managed_files::{FileByteStream, FileContent};

/// Owns file authorization, object I/O, validation, and lifecycle recovery.
///
/// Gateways pass shared request objects and byte streams to this service. The
/// service does not expose database records, OpenDAL operators, or object keys.
pub struct FileService {
    upload_dir: std::path::PathBuf,
    store: Arc<dyn FileStore>,
    history: std::sync::OnceLock<Arc<talos_store::SqliteExecutionStore>>,
    operators: BTreeMap<String, Operator>,
    default_storage_id: String,
    limits: FileStorageLimits,
    allowed_mime_types: BTreeSet<String>,
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod tests;

mod storage;

impl FileService {
    pub fn open(
        config: &talos_config::Config,
        catalog: &talos_storage::SqliteStorage,
    ) -> talos_error::TalosResult<Arc<Self>> {
        Ok(Arc::new(Self::new(
            Arc::new(talos_store::file::SqliteFileStore::new(catalog)),
            storage::build_file_operators(&config.storage.files)?,
            config.storage.files.clone(),
            config.talos_paths().data_dir.join("uploads"),
        )?))
    }
}

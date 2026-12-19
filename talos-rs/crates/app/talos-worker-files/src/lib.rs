//! Durable file resources owned by Worker Manager.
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
use talos_store::project::ProjectStore;

pub use agent_protocol::managed_files::{FileByteStream, FileContent};

/// Owns file authorization, object I/O, validation, and lifecycle recovery.
///
/// Gateways pass shared request objects and byte streams to this service. The
/// service does not expose database records, OpenDAL operators, or object keys.
pub struct FileService {
    upload_dir: std::path::PathBuf,
    store: Arc<dyn FileStore>,
    projects: Option<Arc<dyn ProjectStore>>,
    history: std::sync::OnceLock<Arc<talos_agent_store::WorkerExecutionStore>>,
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
    pub async fn open(
        config: &talos_config::Config,
        catalog: &talos_storage::SqliteStorage,
        projects: Arc<dyn ProjectStore>,
    ) -> talos_error::TalosResult<Arc<Self>> {
        let files = Arc::new(Self::new(
            Arc::new(talos_store::file::DatabaseFileStore::new(catalog)),
            projects,
            storage::build_file_operators(&config.storage.files)?,
            config.storage.files.clone(),
            config.talos_paths().data_dir.join("uploads"),
        )?);
        files.reconcile_incomplete().await?;
        Ok(files)
    }
}

//! Shared personal Workers serialize startup before admitting any journal writers.
use std::{path::PathBuf, sync::Arc};

use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};
use talos_store::execution::WorkerExecutionStore;

/// Coordinates migration and recovery of the Worker execution store.
pub(crate) struct WorkerStartup {
    directory: PathBuf,
    policy: talos_config::WorkerExecutionStorageConfig,
    namespace: Arc<RuntimeLease>,
    maintenance: bool,
    admission: Option<FileLock>,
}

pub(crate) struct RuntimeLease {
    _lock: FileLock,
    exclusive: bool,
}

impl RuntimeLease {
    pub(crate) fn is_exclusive(&self) -> bool {
        self.exclusive
    }
}

impl WorkerStartup {
    /// Elect a maintenance owner, or join an already running personal Worker.
    pub async fn personal(config: &Config) -> TalosResult<Self> {
        let directory = config.talos_paths().data_dir.join("worker");
        let policy = config.storage.worker_execution.clone();
        tokio::task::spawn_blocking(move || {
            let admission = std_fs().with_file_lock(&directory.join("startup.lock"))?;
            let path = directory.join("execution.lock");
            let maintenance = std_fs().try_file_lock(&path)?.is_some();
            let runtime = std_fs().try_shared_file_lock(&path)?.ok_or_else(held)?;
            Ok(Self {
                directory,
                policy,
                namespace: Arc::new(RuntimeLease {
                    _lock: runtime,
                    exclusive: false,
                }),
                admission: Some(admission),
                maintenance,
            })
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Elect Worker startup owner.", error))?
    }

    pub fn exclusive(config: &Config) -> TalosResult<Self> {
        let directory = config.talos_paths().data_dir.join("worker");
        let policy = config.storage.worker_execution.clone();
        let namespace = std_fs()
            .try_file_lock(&directory.join("execution.lock"))?
            .ok_or_else(held)?;
        Ok(Self {
            directory,
            policy,
            namespace: Arc::new(RuntimeLease {
                _lock: namespace,
                exclusive: true,
            }),
            admission: None,
            maintenance: true,
        })
    }

    pub(crate) async fn initialize(
        self,
    ) -> TalosResult<(Arc<RuntimeLease>, Arc<WorkerExecutionStore>)> {
        // Cancellation of the caller must not release the namespace while a
        // blocking log repair, migration, or interrupted-Turn commit is in flight.
        tokio::spawn(async move {
            let path = self.directory.join("execution.sqlite");
            let store = if self.maintenance {
                WorkerExecutionStore::verify_upgrade_source(&path, &self.policy).await?;
                talos_upgrade::run_worker_execution_upgrade(&path).await?;
                let store = WorkerExecutionStore::open(&path, &self.policy).await?;
                store.recover_turn_logs().await?;
                store.recover_interrupted().await?;
                store
            } else {
                WorkerExecutionStore::open_current(&path, &self.policy).await?
            };
            let store = store.with_runtime_lease(self.namespace.clone());
            drop(self.admission);
            Ok((self.namespace, Arc::new(store)))
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Initialize Worker history.", error))?
    }
}

fn held() -> TalosError {
    TalosError::new(
        ErrorCode::SessionHeld,
        "Worker execution namespace is already in use.",
    )
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;

//! Shared personal Workers serialize startup before admitting any journal writers.
use std::{path::PathBuf, sync::Arc};

use talos_agent_store::WorkerExecutionStore;
use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};

/// Coordinates migration and recovery of the Worker execution store.
pub(crate) struct WorkerStartup {
    namespace: Arc<RuntimeLease>,
    maintenance: bool,
    admission: Option<FileLock>,
}

pub(crate) struct RuntimeLease {
    _lock: FileLock,
    exclusive: bool,
    directory: PathBuf,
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
        tokio::task::spawn_blocking(move || {
            let admission = std_fs().with_file_lock(&directory.join("startup.lock"))?;
            let path = directory.join("execution.lock");
            let maintenance = std_fs().try_file_lock(&path)?.is_some();
            let runtime = std_fs().try_shared_file_lock(&path)?.ok_or_else(held)?;
            Ok(Self {
                namespace: Arc::new(RuntimeLease {
                    _lock: runtime,
                    exclusive: false,
                    directory,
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
        let namespace = std_fs()
            .try_file_lock(&directory.join("execution.lock"))?
            .ok_or_else(held)?;
        Ok(Self {
            namespace: Arc::new(RuntimeLease {
                _lock: namespace,
                exclusive: true,
                directory,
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
            let path = self.namespace.directory.join("execution.sqlite");
            let store = if self.maintenance {
                WorkerExecutionStore::verify_upgrade_source(&path).await?;
                talos_upgrade::run_worker_execution_upgrade(&path).await?;
                let store = WorkerExecutionStore::open(&path).await?;
                store.recover_turn_logs().await?;
                store.recover_interrupted().await?;
                store
            } else {
                WorkerExecutionStore::open_current(&path).await?
            };
            let store = store.with_runtime_lease(self.namespace.clone());
            drop(self.admission);
            Ok((self.namespace, Arc::new(store)))
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Initialize Worker history.", error))?
    }
}

impl crate::TalosWorker {
    /// Open Swarm state under the same namespace lease as Worker execution.
    pub async fn open_swarm_store(&self) -> TalosResult<Arc<talos_agent_store::swarm::SwarmStore>> {
        self.execution_namespace.open_swarm_store().await
    }
}

impl RuntimeLease {
    pub(crate) async fn open_swarm_store(
        self: &Arc<Self>,
    ) -> TalosResult<Arc<talos_agent_store::swarm::SwarmStore>> {
        let namespace = self.clone();
        // Personal Workers can share this execution namespace. Serialize the
        // schema open with other startup work and keep the lease through it.
        tokio::spawn(async move {
            let path = namespace.directory.join("startup.lock");
            let _admission = tokio::task::spawn_blocking(move || std_fs().with_file_lock(&path))
                .await
                .map_err(|error| {
                    TalosError::internal_with_source("Lock Worker startup.", error)
                })??;
            let store = talos_agent_store::swarm::SwarmStore::open_worker_store(
                &namespace.directory.join("swarm.sqlite"),
            )
            .await?;
            Ok(Arc::new(store.with_runtime_lease(namespace)))
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Initialize Swarm state.", error))?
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

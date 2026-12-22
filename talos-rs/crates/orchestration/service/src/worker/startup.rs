//! Shared personal Workers serialize startup before admitting any journal writers.
use std::{path::PathBuf, sync::Arc};

use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};
use talos_store::WorkerExecutionStore;

/// Coordinates migration and recovery of the Worker execution store.
pub(crate) struct WorkerStartup {
    database: PathBuf,
    timezone: String,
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
        let directory = config.talos_paths().data_dir.clone();
        let database = config.talos_paths().sqlite_db.clone();
        let timezone = config.agent.kernel.timezone.clone();
        tokio::task::spawn_blocking(move || {
            let admission = std_fs().with_file_lock(&directory.join("startup.lock"))?;
            let path = directory.join("execution.lock");
            let maintenance = std_fs().try_file_lock(&path)?.is_some();
            let runtime = std_fs().try_shared_file_lock(&path)?.ok_or_else(held)?;
            Ok(Self {
                database,
                timezone,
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
        let directory = config.talos_paths().data_dir.clone();
        let database = config.talos_paths().sqlite_db.clone();
        let namespace = std_fs()
            .try_file_lock(&directory.join("execution.lock"))?
            .ok_or_else(held)?;
        Ok(Self {
            database,
            timezone: config.agent.kernel.timezone.clone(),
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
            let path = self.database;
            let store = if self.maintenance {
                let legacy_lock = path.with_file_name("worker").join("execution.lock");
                if legacy_lock.try_exists().map_err(|error| {
                    TalosError::internal_with_source("Inspect legacy Worker lock.", error)
                })? && std_fs().try_file_lock(&legacy_lock)?.is_none()
                {
                    return Err(held());
                }
                talos_upgrade::prepare_execution_database(&path).await?;
                let store = WorkerExecutionStore::open(&path).await?;
                store.set_profile_timezone(&self.timezone)?;
                store.recover_turn_logs().await?;
                store.recover_interrupted().await?;
                store
            } else {
                WorkerExecutionStore::open_current(&path).await?
            };
            store.set_profile_timezone(&self.timezone)?;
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

/// Local management joins the current Worker journal without recovery, Providers or timers.
pub struct WorkerManagement {
    pub environment: Arc<crate::worker::manager::Manager>,
    execution: crate::worker::ingress::WorkerExecution,
    auth: agent_protocol::NodeAuth,
    coordinator: String,
}

impl WorkerManagement {
    pub async fn open(config: &Config, coordinator: String) -> TalosResult<Option<Self>> {
        let path = config.talos_paths().sqlite_db.clone();
        if !tokio::fs::try_exists(&path)
            .await
            .map_err(|e| TalosError::internal_with_source("Inspect Worker journal.", e))?
        {
            return Ok(None);
        }
        let startup = WorkerStartup::personal(config).await?;
        let Some(store) = WorkerExecutionStore::open_existing(&path).await? else {
            return Ok(None);
        };
        let store = Arc::new(store.with_runtime_lease(startup.namespace.clone()));
        store.set_profile_timezone(&config.agent.kernel.timezone)?;
        let settings = Arc::new(std::sync::RwLock::new(config.clone()));
        let worktrees = Arc::new(
            crate::worker::workspace::WorkerWorktreeService::new(
                store.clone(),
                config.talos_paths().talos_home.clone(),
            )
            .with_naming_model(
                settings.clone(),
                crate::worker::runtime::model_router(settings.clone()),
            ),
        );
        let mut execution = crate::worker::ingress::WorkerExecution::new(
            "embedded".into(),
            settings.clone(),
            vec![],
        )
        .with_session_policy(talos_error::SessionOwnerKind::Cli)
        .with_execution_store(store.clone());
        let environment = Arc::new(
            crate::worker::manager::Manager::new(
                settings,
                std::env::var_os("HOME").map(PathBuf::from),
            )
            .with_session_owner(Some(execution.session_owner()))
            .with_execution_history(store)
            .with_worktrees(worktrees),
        );
        execution = execution.with_environment(environment.clone());
        execution.management_agents = Some(Arc::new(
            crate::worker::manager::definitions::runtime_definitions(config)?
                .into_iter()
                .map(|definition| definition.id)
                .collect(),
        ));
        execution.automation_service()?;
        let auth = agent_protocol::NodeAuth {
            node_id: "embedded".into(),
            token: uuid::Uuid::new_v4().to_string(),
        };
        execution.install_local_auth(&auth)?;
        Ok(Some(Self {
            environment,
            execution,
            auth,
            coordinator,
        }))
    }

    pub fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.execution.session_owner()
    }

    pub fn harness(&self, agent_id: &str) -> TalosResult<Arc<dyn agent_protocol::AgentHarness>> {
        self.execution.local_harness(
            agent_id.into(),
            self.auth.clone(),
            self.coordinator.clone(),
            Arc::new(|_, _| Box::pin(async { Err(TalosError::authorization_denied()) })),
        )
    }
}

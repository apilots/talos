//! Shared personal runtimes serialize startup before admitting any journal writers.
use std::{path::PathBuf, sync::Arc};

use talos_config::Config;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};
use talos_store::SqliteExecutionStore;

/// Coordinates migration and recovery of the execution store.
pub(crate) struct ExecutionStartup {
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

impl ExecutionStartup {
    /// Elect a maintenance owner, or join an already running personal runtime.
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
        .map_err(|error| {
            TalosError::internal_with_source("Elect execution startup owner.", error)
        })?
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
    ) -> TalosResult<(Arc<RuntimeLease>, Arc<SqliteExecutionStore>)> {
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
                let store = SqliteExecutionStore::open(&path).await?;
                store.set_profile_timezone(&self.timezone)?;
                store.recover_turn_logs().await?;
                store.recover_interrupted().await?;
                store
            } else {
                SqliteExecutionStore::open_current(&path).await?
            };
            store.set_profile_timezone(&self.timezone)?;
            let store = store.with_runtime_lease(self.namespace.clone());
            drop(self.admission);
            Ok((self.namespace, Arc::new(store)))
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Initialize execution history.", error))?
    }
}

fn held() -> TalosError {
    TalosError::new(
        ErrorCode::SessionHeld,
        "Execution namespace is already in use.",
    )
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;

/// Local management joins the current execution journal without recovery, Providers or timers.
pub struct ExecutionManagement {
    pub environment: Arc<crate::manager::Manager>,
    store: Arc<SqliteExecutionStore>,
    worktrees: Arc<crate::workspace::WorktreeService>,
    config: Arc<std::sync::RwLock<Config>>,
    session_owner: talos_run_control::SessionOwner,
    session_gate: crate::turn::SessionGate,
    management_targets: Arc<std::collections::HashSet<talos_agent::ProviderInstanceKey>>,
    coordinator: String,
}

impl ExecutionManagement {
    pub async fn open(config: &Config, coordinator: String) -> TalosResult<Option<Self>> {
        let path = config.talos_paths().sqlite_db.clone();
        if !tokio::fs::try_exists(&path)
            .await
            .map_err(|e| TalosError::internal_with_source("Inspect execution journal.", e))?
        {
            return Ok(None);
        }
        let startup = ExecutionStartup::personal(config).await?;
        let Some(store) = SqliteExecutionStore::open_existing(&path).await? else {
            return Ok(None);
        };
        let store = Arc::new(store.with_runtime_lease(startup.namespace.clone()));
        store.set_profile_timezone(&config.agent.kernel.timezone)?;
        let data_dir = config.talos_paths().data_dir.clone();
        let settings = Arc::new(std::sync::RwLock::new(config.clone()));
        let worktrees = Arc::new(
            crate::workspace::WorktreeService::new(
                store.clone(),
                config.talos_paths().talos_home.clone(),
            )
            .with_branch_name_generator(
                crate::runtime::builtin_model::worktree_name_generator(
                    settings.clone(),
                    crate::runtime::runtime::model_router(settings.clone()),
                ),
            ),
        );
        let session_owner = talos_run_control::SessionOwner::new(
            data_dir.join("session-locks"),
            talos_error::SessionOwnerKind::Cli,
        );
        let session_gate = crate::turn::SessionGate::new(data_dir.join("execution-admission"));
        let environment = Arc::new(
            crate::manager::Manager::new(
                settings.clone(),
                std::env::var_os("HOME").map(PathBuf::from),
            )
            .with_session_owner(Some(session_owner.clone()))
            .with_execution_history(store.clone())
            .with_worktrees(worktrees.clone()),
        );
        let mut targets: std::collections::HashSet<talos_agent::ProviderInstanceKey> =
            talos_types::AgentProviderKind::ALL
                .into_iter()
                .filter(|kind| {
                    *kind == talos_types::AgentProviderKind::Kernel
                        || crate::runtime::definition_factory::default_provider_command(*kind)
                            .is_some()
                })
                .map(talos_agent::ProviderInstanceKey::Shared)
                .collect();
        for definition in talos_agent::AgentDefinitionLoader::load(&config.agent)? {
            targets.insert(talos_agent::ProviderInstanceKey::Agent(definition.id));
        }
        Ok(Some(Self {
            environment,
            store,
            worktrees,
            config: settings,
            session_owner,
            session_gate,
            management_targets: Arc::new(targets),
            coordinator,
        }))
    }

    pub fn session_owner(&self) -> talos_run_control::SessionOwner {
        self.session_owner.clone()
    }

    pub fn local_environment(&self) -> Arc<dyn agent_protocol::NodeEnvironment> {
        crate::runtime::environment::LocalEnvironment::build(
            self.environment.clone(),
            self.session_gate.clone(),
            Some(self.store.clone()),
            self.session_owner.clone(),
            tokio_util::sync::CancellationToken::new(),
            true,
        )
    }

    pub fn execution_capabilities(&self) -> crate::turn::ExecutionCapabilities {
        crate::turn::ExecutionCapabilities {
            execution_store: Some(self.store.clone()),
            harnesses: None,
            management_targets: Some(self.management_targets.clone()),
            config: Some(self.config.clone()),
            worktrees: Some(self.worktrees.clone()),
            resource_binder: Some(Arc::new(|_| {
                Box::pin(async { Err(TalosError::authorization_denied()) })
            })),
            session_gate: Some(self.session_gate.clone()),
            session_owner: Some(self.session_owner.clone()),
            environment: Some(self.local_environment()),
            host: None,
            peer_id: Some(self.coordinator.clone()),
            #[cfg(any(test, feature = "test-support"))]
            message_queue: None,
            #[cfg(any(test, feature = "test-support"))]
            test_faults: None,
        }
    }
}

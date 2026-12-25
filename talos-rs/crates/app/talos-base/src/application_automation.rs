use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use talos_automation::{Automation, AutomationJob, AutomationJobControl};
use talos_config::Config;
use talos_error::TalosResult;
#[cfg(feature = "server")]
use talos_gateway_http::{ServerLifecycle, ServerLifecycleState};
use talos_service::ProfileUsageRetention;
use talos_store::node::NodeStore;
#[cfg(feature = "server")]
use tokio::signal;
use tracing::error;
#[cfg(feature = "server")]
use tracing::info;

use super::dream_memory_maintenance::DreamMemoryMaintenance;
use super::TalosApplicationRuntime;

const BACKGROUND_TASK_DRAIN_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(feature = "server")]
pub(super) async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("Failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

impl TalosApplicationRuntime {
    pub async fn shutdown(&self) -> TalosResult<()> {
        let reconciliation_result = self.host.stop_background_reconciliation().await;
        let scheduler_result = match &self.execution_host {
            Some(host) => host.stop_automation().await,
            None => Ok(()),
        };
        let automation_result = combine(
            combine(self.automation.shutdown().await, scheduler_result),
            reconciliation_result,
        );
        self.service.begin_execution_drain();
        let execution_result = match &self.execution {
            Some(execution) => {
                execution
                    .stop_execution(BACKGROUND_TASK_DRAIN_TIMEOUT)
                    .await
            }
            None => Ok(()),
        };
        // Cursor recovery still needs the registered Harness until delivery finishes.
        let delivery_result =
            drain_execution_delivery(&self.service, BACKGROUND_TASK_DRAIN_TIMEOUT).await;
        let registration_result = match self.connections_session.lock().await.take() {
            Some(registration) => registration.shutdown().await,
            None => Ok(()),
        };
        let background_result = match &self.execution {
            Some(execution) => execution.shutdown_background_tasks().await,
            None => Ok(()),
        };
        let drain_result = match &self.execution {
            Some(execution) => {
                execution
                    .shutdown_harnesses(BACKGROUND_TASK_DRAIN_TIMEOUT)
                    .await
            }
            None => Ok(()),
        };
        let result = match (automation_result, drain_result) {
            (Ok(()), result) => result,
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(drain_error)) => {
                error!(error = %drain_error, "background task drain failed after automation shutdown error");
                Err(error)
            }
        };
        let result = combine(result, execution_result);
        let result = combine(result, delivery_result);
        let result = combine(result, background_result);
        let result = combine(result, registration_result);
        let result = if let Some(execution) = &self.execution {
            let result = combine(result, execution.browser().shutdown().await);
            combine(result, execution.plugin_manager().shutdown_mcp().await)
        } else {
            result
        };
        let result = match &self.execution_host {
            Some(host) => combine(result, host.shutdown().await),
            None => result,
        };
        {
            self.resource_stop.cancel();
            result
        }
    }
}

/// Starts application-owned maintenance jobs from validated configuration.
pub(super) async fn start_maintenance(
    nodes: Arc<dyn NodeStore>,
    service: Arc<talos_service::TalosService>,
    config: &Config,
    memory: DreamMemoryMaintenance,
    initial_paused: Vec<talos_types::BuiltinJobId>,
    host_maintenance_enabled: bool,
) -> TalosResult<Automation> {
    let timezone = talos_config::parse_timezone(&config.timezone)?;
    if !host_maintenance_enabled {
        return Automation::start(Vec::new()).await;
    }
    let lock_path = maintenance_lock_path(config);
    let profile_config = &config.automation.profile_usage_retention;
    let retention = ProfileUsageRetention::new(nodes, service, profile_config.clone());
    let retention_lock_path = lock_path.clone();
    let jobs = vec![
        AutomationJob::cron_on_start(
            "profile-usage-retention",
            profile_config.cron.clone(),
            timezone,
            move || {
                let retention = retention.clone();
                let lock_path = retention_lock_path.clone();
                run_with_maintenance_lock(
                    lock_path,
                    "profile-usage-retention",
                    move || async move { retention.run().await.map(|_| ()) },
                )
            },
        )
        .with_control(AutomationJobControl {
            paused: initial_paused.contains(&talos_types::BuiltinJobId::ProfileUsageRetention),
            run_once: true,
        }),
        AutomationJob::cron(
            "dream-memory-maintenance",
            config.automation.dream_memory_maintenance.cron.clone(),
            timezone,
            move || {
                let memory = memory.clone();
                let lock_path = lock_path.clone();
                run_with_maintenance_lock(
                    lock_path,
                    "dream-memory-maintenance",
                    move || async move { memory.run().await.map(|_| ()) },
                )
            },
        )
        .with_control(AutomationJobControl {
            paused: initial_paused.contains(&talos_types::BuiltinJobId::DreamMemoryMaintenance),
            run_once: true,
        }),
    ];
    Automation::start(jobs).await
}

pub(super) fn maintenance_lock_path(config: &Config) -> PathBuf {
    config.talos_paths().data_dir.join("maintenance.lock")
}

pub(super) async fn run_with_maintenance_lock<F, Fut>(
    lock_path: PathBuf,
    job_name: &'static str,
    run: F,
) -> TalosResult<()>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = TalosResult<()>>,
{
    use talos_fs::FileSystem;

    let Some(lock) = talos_fs::std_fs().try_file_lock(&lock_path)? else {
        tracing::debug!(
            job = job_name,
            lock_path = %lock_path.display(),
            "Skipping maintenance job because another process holds the maintenance lock"
        );
        return Ok(());
    };
    let result = run().await;
    drop(lock);
    result
}

pub(super) async fn drain_execution_delivery(
    service: &talos_service::TalosService,
    timeout: Duration,
) -> TalosResult<()> {
    tokio::time::timeout(timeout, service.drain_execution_delivery())
        .await
        .map_err(|error| {
            talos_error::TalosError::internal_with_source(
                "Product execution delivery did not finish during shutdown.",
                error,
            )
        })
}

pub(super) fn combine(
    result: TalosResult<()>,
    shutdown_result: TalosResult<()>,
) -> TalosResult<()> {
    match (result, shutdown_result) {
        (Ok(()), result) => result,
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(shutdown_error)) => {
            error!(error = %shutdown_error, "component shutdown failed");
            Err(error)
        }
    }
}

#[cfg(feature = "server")]
pub(super) async fn shutdown_server(
    execution: Option<&talos_service::ExecutionRuntime>,
    automation: &Automation,
    service: &talos_service::TalosService,
    lifecycle: &Arc<ServerLifecycle>,
) -> TalosResult<()> {
    if lifecycle.current() == ServerLifecycleState::Stopped {
        return Ok(());
    }
    if !lifecycle.current().is_quiescing_or_later() {
        lifecycle.store(ServerLifecycleState::Quiescing);
    }
    lifecycle.store(ServerLifecycleState::Draining);

    info!(
        timeout_secs = BACKGROUND_TASK_DRAIN_TIMEOUT.as_secs(),
        "draining background tasks before shutdown"
    );
    let result = automation.shutdown().await;
    service.begin_execution_drain();
    let result = match execution {
        Some(execution) => combine(
            result,
            execution
                .stop_execution(BACKGROUND_TASK_DRAIN_TIMEOUT)
                .await,
        ),
        None => result,
    };
    let result = combine(
        result,
        drain_execution_delivery(service, BACKGROUND_TASK_DRAIN_TIMEOUT).await,
    );
    let result = match execution {
        Some(execution) => combine(
            result,
            execution
                .shutdown_harnesses(BACKGROUND_TASK_DRAIN_TIMEOUT)
                .await,
        ),
        None => result,
    };
    let result = match execution {
        Some(execution) => combine(result, execution.plugin_manager().shutdown_mcp().await),
        None => result,
    };
    lifecycle.store(ServerLifecycleState::Stopped);
    result
}

#[cfg(all(test, feature = "relay-client"))]
#[path = "automation_e2e_tests.rs"]
mod automation_e2e_tests;

#[cfg(test)]
#[path = "application_automation_tests.rs"]
mod tests;

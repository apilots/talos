//! Single shutdown owner for retired Agent Harness instances.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_protocol::AgentHarness;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const BACKGROUND_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
const ESCALATION_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Coordinates background drain, escalation, retry, and single completion across
/// reload, deletion, and host shutdown for retired Harness instances.
#[derive(Clone, Default)]
pub(crate) struct RetiredHarnesses {
    entries: Arc<Mutex<Vec<Arc<RetiredRecord>>>>,
}

struct RetiredRecord {
    agent_id: Option<String>,
    harness: Arc<dyn AgentHarness>,
    stop: CancellationToken,
    state: tokio::sync::Mutex<RetiredState>,
}

enum RetiredState {
    Pending,
    Draining {
        task: JoinHandle<TalosResult<()>>,
        stop: CancellationToken,
    },
    Failed {
        harness: Arc<dyn AgentHarness>,
        error: TalosError,
    },
    Panicked(String),
    Drained,
}

impl RetiredHarnesses {
    /// Register retired harnesses, deduplicating by `Arc::ptr_eq` and starting
    /// background drain tasks when a Tokio runtime is active.
    pub(crate) fn retire(
        &self,
        retired: impl IntoIterator<Item = (Option<String>, Arc<dyn AgentHarness>)>,
    ) {
        let mut entries = self.entries.lock().expect("retired harnesses lock");
        let runtime = tokio::runtime::Handle::try_current().ok();
        for (agent_id, harness) in retired {
            if entries
                .iter()
                .any(|existing| Arc::ptr_eq(&existing.harness, &harness))
            {
                continue;
            }
            let stop = CancellationToken::new();
            let state = match runtime.as_ref() {
                Some(handle) => RetiredState::Draining {
                    task: spawn_drain_task(handle, harness.clone(), stop.clone()),
                    stop: stop.clone(),
                },
                None => RetiredState::Pending,
            };
            entries.push(Arc::new(RetiredRecord {
                agent_id,
                harness,
                stop,
                state: tokio::sync::Mutex::new(state),
            }));
        }
    }

    /// Escalate and stop active executions on all unresolved retired instances.
    pub(crate) async fn stop_retired(&self, timeout: Duration) -> TalosResult<()> {
        let deadline = Instant::now() + timeout;
        let records = self.snapshot_records();
        let mut first_error = None;
        for record in records {
            record.stop.cancel();
            if let Ok(guard) = record.state.try_lock() {
                match &*guard {
                    RetiredState::Drained => {
                        drop(guard);
                        self.remove_record(&record);
                        continue;
                    }
                    RetiredState::Panicked(message) => {
                        let error = panic_error(message);
                        talos_logging::report_error(&error);
                        record_error(&mut first_error, error);
                        continue;
                    }
                    RetiredState::Draining { stop, .. } => {
                        stop.cancel();
                    }
                    RetiredState::Pending | RetiredState::Failed { .. } => {}
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Err(error) = record.harness.stop_execution(remaining).await {
                talos_logging::report_error(&error);
                record_error(&mut first_error, error);
            }
        }
        finish(first_error)
    }

    /// Await or retry all unresolved retired instances for `agent_id`.
    pub(crate) async fn await_agent(&self, agent_id: &str, timeout: Duration) -> TalosResult<()> {
        let records = self
            .snapshot_records()
            .into_iter()
            .filter(|record| record.agent_id.as_deref() == Some(agent_id))
            .collect::<Vec<_>>();
        self.await_records(records, timeout).await
    }

    /// Await or retry all unresolved retired instances within `timeout`.
    pub(crate) async fn drain_all(&self, timeout: Duration) -> TalosResult<()> {
        self.await_records(self.snapshot_records(), timeout).await
    }

    async fn await_records(
        &self,
        records: Vec<Arc<RetiredRecord>>,
        timeout: Duration,
    ) -> TalosResult<()> {
        let deadline = Instant::now() + timeout;
        let mut first_error = None;
        for record in records {
            if let Err(error) = self.await_record(&record, deadline).await {
                record_error(&mut first_error, error);
            }
        }
        finish(first_error)
    }

    async fn await_record(
        &self,
        record: &Arc<RetiredRecord>,
        deadline: Instant,
    ) -> TalosResult<()> {
        let mut guard = record.state.lock().await;
        loop {
            match &mut *guard {
                RetiredState::Drained => {
                    self.remove_record(record);
                    return Ok(());
                }
                RetiredState::Panicked(message) => {
                    return Err(panic_error(message));
                }
                RetiredState::Pending => {
                    let handle = tokio::runtime::Handle::current();
                    let task =
                        spawn_drain_task(&handle, record.harness.clone(), record.stop.clone());
                    *guard = RetiredState::Draining {
                        task,
                        stop: record.stop.clone(),
                    };
                }
                RetiredState::Failed { harness, error } => {
                    if deadline <= Instant::now() {
                        return Err(error.clone());
                    }
                    let handle = tokio::runtime::Handle::current();
                    let task = spawn_drain_task(&handle, harness.clone(), record.stop.clone());
                    *guard = RetiredState::Draining {
                        task,
                        stop: record.stop.clone(),
                    };
                }
                RetiredState::Draining { task, stop } => {
                    let join_result = if task.is_finished() {
                        (&mut *task).await
                    } else {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Err(timeout_error(stop.is_cancelled()));
                        }
                        match tokio::time::timeout_at(deadline, &mut *task).await {
                            Ok(join_result) => join_result,
                            Err(_elapsed) => {
                                return Err(timeout_error(stop.is_cancelled()));
                            }
                        }
                    };
                    return match join_result {
                        Ok(Ok(())) => {
                            *guard = RetiredState::Drained;
                            self.remove_record(record);
                            Ok(())
                        }
                        Ok(Err(error)) => {
                            talos_logging::report_error(&error);
                            *guard = RetiredState::Failed {
                                harness: record.harness.clone(),
                                error: error.clone(),
                            };
                            Err(error)
                        }
                        Err(join_error) => {
                            let message = format_join_error(join_error);
                            let error = panic_error(&message);
                            talos_logging::report_error(&error);
                            *guard = RetiredState::Panicked(message);
                            Err(error)
                        }
                    };
                }
            }
        }
    }

    fn snapshot_records(&self) -> Vec<Arc<RetiredRecord>> {
        self.entries.lock().expect("retired harnesses lock").clone()
    }

    fn remove_record(&self, target: &Arc<RetiredRecord>) {
        self.entries
            .lock()
            .expect("retired harnesses lock")
            .retain(|entry| !Arc::ptr_eq(entry, target));
    }
}

fn spawn_drain_task(
    handle: &tokio::runtime::Handle,
    harness: Arc<dyn AgentHarness>,
    stop: CancellationToken,
) -> JoinHandle<TalosResult<()>> {
    handle.spawn(async move {
        if stop.is_cancelled() {
            let mut result = harness.stop_execution(ESCALATION_SHUTDOWN_TIMEOUT).await;
            let shutdown = harness.shutdown(ESCALATION_SHUTDOWN_TIMEOUT).await;
            if result.is_ok() {
                result = shutdown;
            } else if let Err(error) = shutdown {
                talos_logging::report_error(&error);
            }
            return result;
        }
        harness.drain(BACKGROUND_DRAIN_TIMEOUT).await
    })
}

fn timeout_error(escalated: bool) -> TalosError {
    let message = if escalated {
        "Retired Agent drain timed out after host escalation."
    } else {
        "Retired Agent drain timed out."
    };
    TalosError::new(ErrorCode::Timeout, message)
}

fn panic_error(message: &str) -> TalosError {
    TalosError::new(
        ErrorCode::InternalError,
        format!("Retired Agent drain panicked: {message}"),
    )
}

fn format_join_error(error: JoinError) -> String {
    if !error.is_panic() {
        return error.to_string();
    }
    let payload = error.into_panic();
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn record_error(first: &mut Option<TalosError>, error: TalosError) {
    if first.is_none() {
        *first = Some(error);
    }
}

fn finish(first_error: Option<TalosError>) -> TalosResult<()> {
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

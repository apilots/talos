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
    Draining(JoinHandle<TalosResult<()>>),
    Failed(TalosError),
    Panicked(TalosError),
    Drained,
}

impl RetiredHarnesses {
    pub(crate) fn retire(
        &self,
        retired: impl IntoIterator<Item = (Option<String>, Arc<dyn AgentHarness>)>,
    ) {
        let mut entries = self.entries.lock().expect("retired harnesses lock");
        let rt = tokio::runtime::Handle::try_current().ok();
        for (agent_id, harness) in retired {
            if entries.iter().any(|e| Arc::ptr_eq(&e.harness, &harness)) {
                continue;
            }
            let stop = CancellationToken::new();
            let state = rt.as_ref().map_or(RetiredState::Pending, |h| {
                RetiredState::Draining(self.spawn_drain(h, &harness, &stop))
            });
            entries.push(Arc::new(RetiredRecord {
                agent_id,
                harness,
                stop,
                state: tokio::sync::Mutex::new(state),
            }));
        }
    }

    pub(crate) async fn stop_retired(&self, timeout: Duration) -> TalosResult<()> {
        let deadline = Instant::now() + timeout;
        let records = self.entries.lock().expect("retired harnesses lock").clone();
        let mut first_error = None;
        for record in records {
            record.stop.cancel();
            if let Ok(guard) = record.state.try_lock() {
                match &*guard {
                    RetiredState::Drained => continue,
                    RetiredState::Panicked(err) => {
                        talos_logging::report_error(err);
                        first_error.get_or_insert_with(|| err.clone());
                        continue;
                    }
                    _ => {}
                }
            }
            let stop = record
                .harness
                .stop_execution(deadline.saturating_duration_since(Instant::now()));
            if let Err(err) = tokio::time::timeout_at(deadline, stop)
                .await
                .unwrap_or_else(|_| Err(record.timeout()))
            {
                talos_logging::report_error(&err);
                first_error.get_or_insert(err);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(crate) async fn await_agent(&self, agent_id: &str, timeout: Duration) -> TalosResult<()> {
        self.await_records(Some(agent_id), timeout).await
    }

    pub(crate) async fn drain_all(&self, timeout: Duration) -> TalosResult<()> {
        self.await_records(None, timeout).await
    }

    async fn await_records(&self, agent_id: Option<&str>, timeout: Duration) -> TalosResult<()> {
        let deadline = Instant::now() + timeout;
        let records = self.entries.lock().expect("retired harnesses lock").clone();
        let mut first_error = None;
        for record in records {
            if agent_id.is_some_and(|id| record.agent_id.as_deref() != Some(id)) {
                continue;
            }
            if let Err(err) = self.await_record(&record, deadline).await {
                first_error.get_or_insert(err);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn await_record(
        &self,
        record: &Arc<RetiredRecord>,
        deadline: Instant,
    ) -> TalosResult<()> {
        let mut guard = tokio::time::timeout_at(deadline, record.state.lock())
            .await
            .map_err(|_| record.timeout())?;
        loop {
            match &mut *guard {
                RetiredState::Drained => return Ok(()),
                RetiredState::Panicked(err) => return Err(err.clone()),
                RetiredState::Failed(err) if deadline <= Instant::now() => return Err(err.clone()),
                RetiredState::Pending | RetiredState::Failed(_) => {
                    let h = tokio::runtime::Handle::current();
                    *guard =
                        RetiredState::Draining(self.spawn_drain(&h, &record.harness, &record.stop));
                }
                RetiredState::Draining(task) => {
                    let joined = if task.is_finished() {
                        (&mut *task).await
                    } else {
                        tokio::time::timeout_at(deadline, &mut *task)
                            .await
                            .map_err(|_| record.timeout())?
                    };
                    return match joined {
                        Ok(Ok(())) => {
                            *guard = RetiredState::Drained;
                            Ok(())
                        }
                        Ok(Err(err)) => {
                            talos_logging::report_error(&err);
                            *guard = RetiredState::Failed(err.clone());
                            Err(err)
                        }
                        Err(join_err) => {
                            let err = panic_error(join_err);
                            talos_logging::report_error(&err);
                            *guard = RetiredState::Panicked(err.clone());
                            Err(err)
                        }
                    };
                }
            }
        }
    }

    fn spawn_drain(
        &self,
        handle: &tokio::runtime::Handle,
        harness: &Arc<dyn AgentHarness>,
        stop: &CancellationToken,
    ) -> JoinHandle<TalosResult<()>> {
        // The owner holds the JoinHandle. A successful task releases its own record
        // without waiting on the state lock that a concurrent delete may hold.
        let entries = Arc::downgrade(&self.entries);
        let (harness, stop) = (harness.clone(), stop.clone());
        handle.spawn(async move {
            if stop.is_cancelled() {
                let stop_res = harness.stop_execution(ESCALATION_SHUTDOWN_TIMEOUT).await;
                let shut_res = harness.shutdown(ESCALATION_SHUTDOWN_TIMEOUT).await;
                if let (Err(_), Err(shut_err)) = (&stop_res, &shut_res) {
                    talos_logging::report_error(shut_err);
                }
                stop_res.and(shut_res)?;
            } else {
                harness.drain(BACKGROUND_DRAIN_TIMEOUT).await?;
            }
            if let Some(entries) = entries.upgrade() {
                entries
                    .lock()
                    .expect("retired harnesses lock")
                    .retain(|record| !Arc::ptr_eq(&record.harness, &harness));
            }
            Ok(())
        })
    }
}

impl RetiredRecord {
    fn timeout(&self) -> TalosError {
        let message = if self.stop.is_cancelled() {
            "Retired Agent drain timed out after host escalation."
        } else {
            "Retired Agent drain timed out."
        };
        TalosError::new(ErrorCode::Timeout, message)
    }
}

fn panic_error(error: JoinError) -> TalosError {
    let msg = if error.is_panic() {
        let p = error.into_panic();
        p.downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic payload".to_owned())
    } else {
        error.to_string()
    };
    TalosError::new(
        ErrorCode::InternalError,
        format!("Retired Agent drain panicked: {msg}"),
    )
}

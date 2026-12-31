//! Outbound batched authorization sync task and independent expiry loop.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use talos_types::ConnectionAuth;
use tokio::sync::Notify;
use tokio::time::{sleep_until, timeout_at, Instant};
use tokio_util::sync::CancellationToken;

use super::reconcile::{SentSyncRecord, SyncPageOutcome, SyncPlan};
use super::state::RegistryState;
use super::{RemoteControlTransport, RemoteSessionClock};

/// Single outbound authorization sync task per active Host.
///
/// Stops fast polling whenever no pending or live Direct/Tunnel sessions exist,
/// wakes immediately for new pending admissions, wake recovery or control gaps,
/// batches active sessions into one request at most every 5 s, and enforces the
/// 3 s per-sync timeout bounded by remaining freshness.
pub(super) async fn run_sync_loop(
    state: Arc<Mutex<RegistryState>>,
    transport: Arc<dyn RemoteControlTransport>,
    clock: Arc<dyn RemoteSessionClock>,
    wake_sync: Arc<Notify>,
    expiry_notify: Arc<Notify>,
    shutdown: CancellationToken,
) {
    loop {
        if shutdown.is_cancelled() {
            return;
        }

        let plan = {
            let now_mono = clock.now_monotonic();
            let mut guard = state.lock().expect("remote session state poisoned");
            guard.next_sync_plan(now_mono)
        };

        match plan {
            SyncPlan::Idle => {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    _ = wake_sync.notified() => {}
                }
            }
            SyncPlan::WaitUntil(deadline) => {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    _ = wake_sync.notified() => {}
                    _ = sleep_until(deadline) => {}
                }
            }
            SyncPlan::RunNow {
                record,
                lease_auth,
                timeout,
            } => {
                execute_sync_round(
                    &state,
                    &transport,
                    &clock,
                    &expiry_notify,
                    &shutdown,
                    *record,
                    lease_auth,
                    timeout,
                )
                .await;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_sync_round(
    state: &Arc<Mutex<RegistryState>>,
    transport: &Arc<dyn RemoteControlTransport>,
    clock: &Arc<dyn RemoteSessionClock>,
    expiry_notify: &Arc<Notify>,
    shutdown: &CancellationToken,
    mut record: SentSyncRecord,
    mut lease_auth: ConnectionAuth,
    timeout: Duration,
) {
    let deadline = record.send_time + timeout;

    loop {
        let result = tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                if let Ok(mut guard) = state.lock() {
                    guard.abort_staged_snapshot();
                }
                return;
            }
            res = timeout_at(
                deadline,
                transport.sync_authorization(&lease_auth, record.request.clone()),
            ) => res,
        };

        let response = match result {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                tracing::debug!(error = %error, "Authorization sync request failed");
                let now_mono = clock.now_monotonic();
                let mut guard = state.lock().expect("remote session state poisoned");
                guard.schedule_retry_after_failure(now_mono);
                drop(guard);
                expiry_notify.notify_one();
                return;
            }
            Err(_) => {
                tracing::debug!("Authorization sync request timed out");
                let now_mono = clock.now_monotonic();
                let mut guard = state.lock().expect("remote session state poisoned");
                guard.schedule_retry_after_failure(now_mono);
                drop(guard);
                expiry_notify.notify_one();
                return;
            }
        };

        let outcome = {
            let now_mono = clock.now_monotonic();
            let mut guard = state.lock().expect("remote session state poisoned");
            guard.apply_sync_page(&record, response, now_mono)
        };

        expiry_notify.notify_one();

        match outcome {
            Ok(SyncPageOutcome::Completed) => return,
            Ok(SyncPageOutcome::NeedNextPage {
                next_record,
                lease_auth: next_lease,
            }) => {
                record = *next_record;
                lease_auth = next_lease;
            }
            Err(error) => {
                tracing::debug!(error = %error, "Authorization sync response rejected");
                let now_mono = clock.now_monotonic();
                let mut guard = state.lock().expect("remote session state poisoned");
                guard.schedule_retry_after_failure(now_mono);
                return;
            }
        }
    }
}

/// Independent monotonic expiry loop.
///
/// Evicts expired pending admissions, live sessions (including idle SSE streams),
/// and Host leases without waiting on network I/O or sync progress.
pub(super) async fn run_expiry_loop(
    state: Arc<Mutex<RegistryState>>,
    clock: Arc<dyn RemoteSessionClock>,
    expiry_notify: Arc<Notify>,
    shutdown: CancellationToken,
) {
    loop {
        if shutdown.is_cancelled() {
            return;
        }

        let next_deadline: Option<Instant> = {
            let now_mono = clock.now_monotonic();
            let mut guard = state.lock().expect("remote session state poisoned");
            guard.evict_expired(now_mono);
            guard.next_expiry_deadline()
        };

        match next_deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    _ = expiry_notify.notified() => {}
                    _ = sleep_until(deadline) => {}
                }
            }
            None => {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    _ = expiry_notify.notified() => {}
                }
            }
        }
    }
}

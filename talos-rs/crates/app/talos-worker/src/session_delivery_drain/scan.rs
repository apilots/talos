//! Bounded startup, idle, and background delivery scans with per-Session exponential backoff,
//! fair round-robin cursor progress, and clean shutdown.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use agent_protocol::SessionScanScope;
use talos_agent_store::{WorkerDeliveryReceiptStatus, WorkerPendingDeliveryHead};
use talos_error::{ErrorCode, TalosResult};

use crate::session_delivery::DeliveryAdmissionRuntime;
use crate::{TalosWorker, WorkerAdmitDeliveryRequest};

use super::owner_leases::{prune_all_dead_queue_owners, QueueOwnerLeases};

const DEFAULT_MAX_SESSIONS_PER_SCAN: usize = 32;
const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(250);
const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(5);
pub(crate) const DELIVERY_DRAIN_INTERVAL: Duration = Duration::from_secs(1);

struct DeliveryScanPolicy {
    scope: SessionScanScope,
    selected_session: Option<String>,
}

impl Default for DeliveryScanPolicy {
    fn default() -> Self {
        Self {
            scope: SessionScanScope::All,
            selected_session: None,
        }
    }
}

struct SessionBackoff {
    delay: Duration,
    next_attempt: Instant,
}

#[derive(Default)]
struct DeliverySchedulerState {
    cursor_session_id: Option<String>,
    prefer_cursor_next: bool,
    backoff: HashMap<String, SessionBackoff>,
    urgent_sessions: VecDeque<String>,
    urgent_set: HashSet<String>,
}

/// Process-local scheduler state owned by `TalosWorker` (no Server callback or automation dependency).
pub(crate) struct SessionDeliveryDrainState {
    stopping: AtomicBool,
    scan_policy: Mutex<DeliveryScanPolicy>,
    scheduler: Mutex<DeliverySchedulerState>,
    wake_handle: Mutex<Option<talos_guard_task::GuardTaskHandle>>,
    max_sessions_per_scan: usize,
    initial_backoff: Duration,
    max_backoff: Duration,
}

impl Default for SessionDeliveryDrainState {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_SESSIONS_PER_SCAN,
            DEFAULT_INITIAL_BACKOFF,
            DEFAULT_MAX_BACKOFF,
        )
    }
}

impl SessionDeliveryDrainState {
    pub(crate) fn with_limits(
        max_sessions_per_scan: usize,
        initial_backoff: Duration,
        max_backoff: Duration,
    ) -> Self {
        Self {
            stopping: AtomicBool::new(false),
            scan_policy: Mutex::new(DeliveryScanPolicy::default()),
            scheduler: Mutex::new(DeliverySchedulerState::default()),
            wake_handle: Mutex::new(None),
            max_sessions_per_scan: max_sessions_per_scan.max(1),
            initial_backoff,
            max_backoff,
        }
    }

    pub(super) fn max_sessions_per_scan(&self) -> usize {
        self.max_sessions_per_scan
    }

    pub(crate) fn set_wake_handle(&self, handle: talos_guard_task::GuardTaskHandle) {
        *self
            .wake_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
    }

    pub(crate) fn set_scan_scope(&self, scope: SessionScanScope) {
        self.scan_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .scope = scope;
        if scope != SessionScanScope::Disabled {
            self.wake_all();
        }
    }

    pub(crate) fn select_session(&self, session_id: &str) {
        let mut policy = self
            .scan_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        policy.selected_session = Some(session_id.to_owned());
        let wake = policy.scope == SessionScanScope::Selected;
        drop(policy);
        if wake {
            self.notify_session_ready(session_id);
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    pub(crate) fn begin_stop(&self) {
        self.stopping.store(true, Ordering::Release);
    }

    fn scan_policy_snapshot(&self) -> (SessionScanScope, Option<String>) {
        let policy = self
            .scan_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (policy.scope, policy.selected_session.clone())
    }

    fn includes_session(&self, session_id: &str) -> bool {
        let (scope, selected) = self.scan_policy_snapshot();
        match scope {
            SessionScanScope::Disabled => false,
            SessionScanScope::Selected => selected.as_deref() == Some(session_id),
            SessionScanScope::All => true,
        }
    }

    /// Clear per-Session backoff and queue an immediate wakeup for `session_id`.
    pub(crate) fn notify_session_ready(&self, session_id: &str) {
        if self.is_stopping() || !self.includes_session(session_id) {
            return;
        }
        {
            let mut state = self
                .scheduler
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.backoff.remove(session_id);
            if state.urgent_set.insert(session_id.to_owned()) {
                state.urgent_sessions.push_back(session_id.to_owned());
            }
        }
        self.wake_all();
    }

    pub(crate) fn wake_all(&self) {
        if self.is_stopping() {
            return;
        }
        if let Some(handle) = self
            .wake_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            handle.wake();
        }
    }

    fn clear_backoff(&self, session_id: &str) {
        self.scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .backoff
            .remove(session_id);
    }

    fn record_backoff(&self, session_id: &str, now: Instant) {
        let mut state = self
            .scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let next_delay = match state.backoff.get(session_id) {
            Some(prev) => prev.delay.saturating_mul(2).min(self.max_backoff),
            None => self.initial_backoff,
        };
        state.backoff.insert(
            session_id.to_owned(),
            SessionBackoff {
                delay: next_delay,
                next_attempt: now + next_delay,
            },
        );
    }

    fn is_in_backoff(&self, session_id: &str, now: Instant) -> bool {
        self.scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .backoff
            .get(session_id)
            .is_some_and(|entry| entry.next_attempt > now)
    }

    fn pop_urgent_sessions(&self, limit: usize) -> Vec<String> {
        let mut state = self
            .scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut drained = Vec::with_capacity(limit.min(state.urgent_sessions.len()));
        while drained.len() < limit {
            let Some(session_id) = state.urgent_sessions.pop_front() else {
                break;
            };
            state.urgent_set.remove(&session_id);
            drained.push(session_id);
        }
        drained
    }

    fn take_prefer_cursor_turn(&self) -> bool {
        let mut state = self
            .scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prefer = state.prefer_cursor_next;
        state.prefer_cursor_next = !prefer;
        prefer
    }

    fn cursor(&self) -> Option<String> {
        self.scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cursor_session_id
            .clone()
    }

    fn set_cursor(&self, cursor: Option<String>) {
        self.scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cursor_session_id = cursor;
    }

    #[cfg(test)]
    pub(crate) fn clear_all_backoff(&self) {
        self.scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .backoff
            .clear();
    }

    #[cfg(test)]
    pub(crate) fn has_backoff(&self, session_id: &str) -> bool {
        self.is_in_backoff(session_id, Instant::now())
    }
}

/// Cycle-free background drain task: holds ONLY `Weak` references so dropping `TalosWorker`
/// synchronously releases the runtime lease and cancels background tasks.
pub(crate) struct SessionDeliveryDrainTask {
    admission: Weak<DeliveryAdmissionRuntime>,
    execution_boundary: Weak<Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    delivery_drain: Weak<SessionDeliveryDrainState>,
    queue_owner_leases: Weak<QueueOwnerLeases>,
}

impl SessionDeliveryDrainTask {
    pub(crate) fn new(worker: &TalosWorker) -> Self {
        Self {
            admission: Arc::downgrade(&worker.delivery_admission),
            execution_boundary: Arc::downgrade(&worker.execution_boundary),
            delivery_drain: Arc::downgrade(&worker.delivery_drain),
            queue_owner_leases: Arc::downgrade(&worker.queue_owner_leases),
        }
    }
}

impl talos_guard_task::GuardTask for SessionDeliveryDrainTask {
    async fn run(&self, context: talos_guard_task::GuardTaskContext) -> TalosResult<()> {
        if context.is_cancelled() {
            return Ok(());
        }
        let (Some(admission), Some(execution_boundary), Some(delivery_drain), Some(owner_leases)) = (
            self.admission.upgrade(),
            self.execution_boundary.upgrade(),
            self.delivery_drain.upgrade(),
            self.queue_owner_leases.upgrade(),
        ) else {
            return Ok(());
        };
        if delivery_drain.is_stopping() {
            return Ok(());
        }
        if let Err(error) = drain_pending_deliveries_inner(
            &admission,
            &execution_boundary,
            &delivery_drain,
            &owner_leases,
            delivery_drain.max_sessions_per_scan(),
        )
        .await
        {
            if !error.is_code(ErrorCode::ServiceUnavailable) {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }
}

impl TalosWorker {
    /// Restrict or enable background delivery scanning for this Worker runtime.
    pub fn set_delivery_scan_scope(&self, scope: SessionScanScope) {
        self.delivery_drain.set_scan_scope(scope);
    }

    /// Focus a `Selected`-scoped Worker on one Session and wake its drain scheduler.
    pub fn select_delivery_scan_session(&self, session_id: &str) {
        self.delivery_drain.select_session(session_id);
    }

    #[cfg(test)]
    pub(crate) async fn drain_pending_deliveries_once(&self) -> TalosResult<usize> {
        drain_pending_deliveries_inner(
            &self.delivery_admission,
            &self.execution_boundary,
            &self.delivery_drain,
            &self.queue_owner_leases,
            self.delivery_drain.max_sessions_per_scan(),
        )
        .await
    }
}

pub(super) async fn drain_pending_deliveries_inner(
    runtime: &DeliveryAdmissionRuntime,
    execution_boundary: &Arc<Mutex<Option<crate::rpc_host::WorkerBoundary>>>,
    delivery_drain: &SessionDeliveryDrainState,
    owner_leases: &QueueOwnerLeases,
    max_sessions: usize,
) -> TalosResult<usize> {
    if delivery_drain.is_stopping() || max_sessions == 0 {
        return Ok(0);
    }
    let Some((host, auth)) = ({
        let boundary = execution_boundary.lock().expect("Worker boundary lock");
        boundary.as_ref().and_then(|entry| {
            (entry.embedded && !entry.host.is_finished())
                .then(|| (entry.host.clone(), entry.auth.clone()))
        })
    }) else {
        return Ok(0);
    };

    // Prune crashed sibling queue owners via local OS liveness proof even when no pending
    // deliveries exist (e.g. a dead sibling blocking only Loop/Goal).
    let _ = prune_all_dead_queue_owners(runtime, delivery_drain, owner_leases).await?;

    let (scope, selected) = delivery_drain.scan_policy_snapshot();
    if scope == SessionScanScope::Disabled {
        return Ok(0);
    }

    let now = Instant::now();
    let mut candidates: Vec<WorkerPendingDeliveryHead> = Vec::new();
    let mut seen_sessions: HashSet<String> = HashSet::new();

    match scope {
        SessionScanScope::Disabled => return Ok(0),
        SessionScanScope::Selected => {
            let Some(session_id) = selected else {
                return Ok(0);
            };
            if !delivery_drain.is_in_backoff(&session_id, now) {
                if let Some(head) = runtime
                    .execution_store
                    .pending_delivery_head_for_session(&session_id)
                    .await?
                {
                    candidates.push(head);
                }
            }
        }
        SessionScanScope::All => {
            // Guarantee fair round-robin cursor progress even under continuous urgent traffic:
            // - For budget >= 2, reserve at least 1 slot for cursor pagination.
            // - For budget == 1, alternate between urgent wakeups and cursor pagination.
            let prefer_cursor = max_sessions == 1 && delivery_drain.take_prefer_cursor_turn();
            let urgent_budget = if prefer_cursor {
                0
            } else if max_sessions > 1 {
                max_sessions - 1
            } else {
                1
            };

            if urgent_budget > 0 {
                collect_urgent_candidates(
                    runtime,
                    delivery_drain,
                    urgent_budget,
                    now,
                    &mut seen_sessions,
                    &mut candidates,
                )
                .await?;
            }

            let remaining = max_sessions.saturating_sub(candidates.len());
            if remaining > 0 {
                let cursor = delivery_drain.cursor();
                let page = runtime
                    .execution_store
                    .list_pending_delivery_heads(remaining, cursor.as_deref())
                    .await?;
                let next_cursor = if page.len() < remaining {
                    None
                } else {
                    page.last().map(|head| head.target_session_id.clone())
                };
                delivery_drain.set_cursor(next_cursor);
                for head in page {
                    if seen_sessions.insert(head.target_session_id.clone())
                        && !delivery_drain.is_in_backoff(&head.target_session_id, now)
                    {
                        candidates.push(head);
                    }
                }
            }

            let leftover = max_sessions.saturating_sub(candidates.len());
            if leftover > 0 {
                collect_urgent_candidates(
                    runtime,
                    delivery_drain,
                    leftover,
                    now,
                    &mut seen_sessions,
                    &mut candidates,
                )
                .await?;
            }
        }
    }

    let mut progressed = 0usize;
    for head in candidates {
        if delivery_drain.is_stopping() {
            break;
        }
        let session_id = head.target_session_id.clone();
        if !delivery_drain.includes_session(&session_id) {
            continue;
        }
        match runtime
            .admit_with_host(
                host.clone(),
                auth.clone(),
                WorkerAdmitDeliveryRequest {
                    delivery_id: head.delivery_id,
                    user_id: head.user_id,
                    session_owner_kind: None,
                },
            )
            .await
        {
            Ok(outcome) => match outcome.receipt.status {
                WorkerDeliveryReceiptStatus::Admitted { .. } => {
                    progressed += 1;
                    delivery_drain.clear_backoff(&session_id);
                }
                WorkerDeliveryReceiptStatus::Rejected { .. } => {
                    progressed += 1;
                    delivery_drain.notify_session_ready(&session_id);
                }
                WorkerDeliveryReceiptStatus::Pending => {
                    let unblocked =
                        prune_all_dead_queue_owners(runtime, delivery_drain, owner_leases).await?;
                    if unblocked.iter().any(|id| id == &session_id) {
                        delivery_drain.notify_session_ready(&session_id);
                    } else {
                        delivery_drain.record_backoff(&session_id, now);
                    }
                }
            },
            Err(error) => {
                delivery_drain.record_backoff(&session_id, now);
                if !is_expected_drain_deferral(&error) {
                    talos_logging::report_error(&error);
                }
            }
        }
    }

    Ok(progressed)
}

async fn collect_urgent_candidates(
    runtime: &DeliveryAdmissionRuntime,
    delivery_drain: &SessionDeliveryDrainState,
    limit: usize,
    now: Instant,
    seen_sessions: &mut HashSet<String>,
    candidates: &mut Vec<WorkerPendingDeliveryHead>,
) -> TalosResult<()> {
    for session_id in delivery_drain.pop_urgent_sessions(limit) {
        if !seen_sessions.insert(session_id.clone()) {
            continue;
        }
        if delivery_drain.is_in_backoff(&session_id, now) {
            continue;
        }
        if let Some(head) = runtime
            .execution_store
            .pending_delivery_head_for_session(&session_id)
            .await?
        {
            candidates.push(head);
        }
    }
    Ok(())
}

fn is_expected_drain_deferral(error: &talos_error::TalosError) -> bool {
    error.is_code(ErrorCode::Conflict)
        || error.is_code(ErrorCode::ActiveTurnRunning)
        || error.is_code(ErrorCode::SessionHeld)
        || error.is_code(ErrorCode::ServiceUnavailable)
}

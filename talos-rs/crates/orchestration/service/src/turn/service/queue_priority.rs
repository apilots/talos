//! Embedded product-owner queue priority coordination and bounded User-queue recovery.
//!
//! Scoped strictly to `"embedded"` Sessions; remote Sessions bypass this port so ordinary
//! remote queue operations never depend on unsupported remote priority RPCs.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use agent_protocol::{
    SessionQueueOwnerReconcile, SessionQueuePriorityEntry, SessionQueuePriorityUpdate,
    SessionScanScope,
};
use talos_error::{ErrorCode, TalosResult};
use talos_store::session::SessionRecord;
use talos_types::{AgentUserInput, MessageQueue, QueuedMessageSource};
use uuid::Uuid;

use crate::session::SessionService;
use crate::SessionMessageQueueService;

use super::TurnService;

pub type EmbeddedDeliveryFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type EmbeddedSessionDeliveryGuard = Box<dyn Send + Sync>;

const EMBEDDED_NODE_ID: &str = "embedded";
const MAX_EMBEDDED_QUEUE_RECOVERY_PER_SCAN: usize = 32;

pub use talos_types::EmbeddedDeliveryAttribution;

/// Direct in-process port to a cohosted embedded `TalosWorker` (no wire RPC or remote routing).
pub trait EmbeddedSessionDeliveryPort: Send + Sync {
    fn claim_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<u64>>;

    fn publish_session_queue_priority<'a>(
        &'a self,
        update: SessionQueuePriorityUpdate,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>>;

    fn reconcile_session_queue_owner<'a>(
        &'a self,
        reconcile: SessionQueueOwnerReconcile,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>>;

    fn release_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
        owner_epoch: u64,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>>;

    fn has_pending_session_delivery<'a>(
        &'a self,
        session_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<bool>>;

    /// Try to acquire the cohosted Worker's per-Session delivery gate without blocking.
    fn try_acquire_session_delivery_gate(
        &self,
        session_id: &str,
    ) -> Option<EmbeddedSessionDeliveryGuard>;

    fn acquire_session_delivery_gate<'a>(
        &'a self,
        session_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, EmbeddedSessionDeliveryGuard>;

    fn set_delivery_scan_scope(&self, scope: SessionScanScope);

    fn select_delivery_scan_session(&self, session_id: &str);

    fn invalidate_delivery_policy<'a>(
        &'a self,
        _session_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Embedded Worker does not support trusted delivery configuration.",
            ))
        })
    }

    fn publish_delivery_policy<'a>(
        &'a self,
        _context: &'a agent_protocol::AgentContext,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Embedded Worker does not support trusted delivery configuration.",
            ))
        })
    }

    fn replay_client_delivery<'a>(
        &'a self,
        _user_id: &'a str,
        _request: talos_types::SessionSendRequest,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<Option<talos_types::SessionSendResponse>>> {
        Box::pin(async { Ok(None) })
    }

    fn reserve_client_delivery<'a>(
        &'a self,
        user_id: &'a str,
        request: talos_types::SessionSendRequest,
        context: &'a agent_protocol::AgentContext,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<talos_types::SessionSendResponse>>;

    fn read_delivery_attribution<'a>(
        &'a self,
        _delivery_id: &'a str,
        _user_id: &'a str,
    ) -> EmbeddedDeliveryFuture<'a, TalosResult<Option<EmbeddedDeliveryAttribution>>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Clone)]
pub(crate) struct QueuePriorityOwner {
    inner: Arc<QueuePriorityOwnerInner>,
}

#[derive(Default)]
struct DirtyPriorityState {
    next_token: u64,
    sessions: HashMap<String, u64>,
}

struct QueuePriorityOwnerInner {
    owner_id: String,
    owner_epoch: AtomicU64,
    revision: AtomicU64,
    port: RwLock<Option<Arc<dyn EmbeddedSessionDeliveryPort>>>,
    publish_lock: tokio::sync::Mutex<()>,
    dirty: Mutex<DirtyPriorityState>,
    recovery_cursor: Mutex<Option<String>>,
}

impl Default for QueuePriorityOwner {
    fn default() -> Self {
        Self {
            inner: Arc::new(QueuePriorityOwnerInner {
                owner_id: format!("queue-owner-{}", Uuid::new_v4().simple()),
                owner_epoch: AtomicU64::new(0),
                revision: AtomicU64::new(0),
                port: RwLock::new(None),
                publish_lock: tokio::sync::Mutex::new(()),
                dirty: Mutex::new(DirtyPriorityState::default()),
                recovery_cursor: Mutex::new(None),
            }),
        }
    }
}

impl QueuePriorityOwner {
    pub(crate) fn set_port(&self, port: Arc<dyn EmbeddedSessionDeliveryPort>) {
        *self
            .inner
            .port
            .write()
            .expect("embedded delivery port lock") = Some(port);
    }

    pub(crate) fn embedded_port(&self) -> Option<Arc<dyn EmbeddedSessionDeliveryPort>> {
        self.inner
            .port
            .read()
            .expect("embedded delivery port lock")
            .clone()
    }

    fn owner_id(&self) -> &str {
        &self.inner.owner_id
    }

    fn current_epoch(&self) -> u64 {
        self.inner.owner_epoch.load(Ordering::Acquire)
    }

    fn set_epoch(&self, epoch: u64) {
        self.inner.owner_epoch.store(epoch, Ordering::Release);
    }

    fn next_revision(&self) -> u64 {
        self.inner.revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub(crate) fn mark_dirty(&self, session_id: &str) -> u64 {
        let mut state = self.inner.dirty.lock().expect("dirty queue priority lock");
        state.next_token += 1;
        let token = state.next_token;
        state.sessions.insert(session_id.to_owned(), token);
        token
    }

    pub(crate) fn mark_dirty_for_session(&self, session: &SessionRecord) {
        if session.execution_node_id == EMBEDDED_NODE_ID && self.embedded_port().is_some() {
            self.mark_dirty(&session.id);
        }
    }

    fn dirty_watermark(&self) -> u64 {
        self.inner
            .dirty
            .lock()
            .expect("dirty queue priority lock")
            .next_token
    }

    fn is_dirty(&self, session_id: &str) -> bool {
        self.inner
            .dirty
            .lock()
            .expect("dirty queue priority lock")
            .sessions
            .contains_key(session_id)
    }

    fn clear_dirty_up_to_for_session(&self, session_id: &str, watermark: u64) {
        let mut state = self.inner.dirty.lock().expect("dirty queue priority lock");
        if state
            .sessions
            .get(session_id)
            .is_some_and(|token| *token <= watermark)
        {
            state.sessions.remove(session_id);
        }
    }

    fn clear_dirty_up_to(&self, watermark: u64) {
        let mut state = self.inner.dirty.lock().expect("dirty queue priority lock");
        state.sessions.retain(|_, token| *token > watermark);
    }

    fn take_dirty_snapshot(&self) -> Vec<String> {
        self.inner
            .dirty
            .lock()
            .expect("dirty queue priority lock")
            .sessions
            .keys()
            .cloned()
            .collect()
    }

    fn select_recovery_batch(&self, candidates: &BTreeSet<String>, limit: usize) -> Vec<String> {
        let mut cursor_guard = self
            .inner
            .recovery_cursor
            .lock()
            .expect("queue recovery cursor lock");
        if candidates.is_empty() || limit == 0 {
            *cursor_guard = None;
            return Vec::new();
        }
        let mut batch = Vec::with_capacity(limit.min(candidates.len()));
        if let Some(cursor) = cursor_guard.as_deref() {
            for id in candidates.iter().filter(|id| id.as_str() > cursor) {
                if batch.len() >= limit {
                    break;
                }
                batch.push(id.clone());
            }
        }
        if batch.len() < limit {
            for id in candidates {
                if batch.len() >= limit {
                    break;
                }
                if !batch.contains(id) {
                    batch.push(id.clone());
                }
            }
        }
        *cursor_guard = if batch.len() >= candidates.len() {
            None
        } else {
            batch.last().cloned()
        };
        batch
    }

    /// Serialized snapshot + revisioned priority publication for one embedded Session.
    pub(crate) async fn publish(
        &self,
        session: &SessionRecord,
        sessions: &SessionService,
        message_queue: &SessionMessageQueueService,
    ) -> TalosResult<()> {
        if session.execution_node_id != EMBEDDED_NODE_ID {
            return Ok(());
        }
        let Some(port) = self.embedded_port() else {
            return Ok(());
        };
        let _guard = self.inner.publish_lock.lock().await;
        let dirty_watermark = self.dirty_watermark();
        let owner_epoch = self.ensure_epoch_locked(port.as_ref()).await?;
        let generation = sessions.product_history_generation(&session.id).await?;
        let pending_user_count = pending_user_count(message_queue, &session.id)?;
        let revision = self.next_revision();
        port.publish_session_queue_priority(SessionQueuePriorityUpdate {
            session_id: session.id.clone(),
            generation,
            owner_id: self.owner_id().to_owned(),
            owner_epoch,
            revision,
            pending_user_count,
            queue_held: false,
        })
        .await?;
        self.clear_dirty_up_to_for_session(&session.id, dirty_watermark);
        Ok(())
    }

    /// Best-effort publication used on release/delete/ack/clear paths: records dirty state on
    /// transient failure so product-side bounded recovery automatically retries it.
    pub(crate) async fn publish_best_effort(
        &self,
        session: &SessionRecord,
        sessions: &SessionService,
        message_queue: &SessionMessageQueueService,
    ) -> bool {
        if session.execution_node_id != EMBEDDED_NODE_ID || self.embedded_port().is_none() {
            return false;
        }
        if let Err(error) = self.publish(session, sessions, message_queue).await {
            self.mark_dirty(&session.id);
            talos_logging::report_error(&error);
            return false;
        }
        true
    }

    async fn ensure_epoch_locked(
        &self,
        port: &dyn EmbeddedSessionDeliveryPort,
    ) -> TalosResult<u64> {
        let current = self.current_epoch();
        if current > 0 {
            return Ok(current);
        }
        let epoch = port.claim_session_queue_owner(self.owner_id()).await?;
        self.set_epoch(epoch);
        Ok(epoch)
    }
}

impl TurnService {
    pub(crate) fn set_embedded_session_delivery_port(
        &self,
        port: Arc<dyn EmbeddedSessionDeliveryPort>,
    ) {
        self.queue_priority.set_port(port);
    }

    pub(crate) fn uses_embedded_queue_priority(&self, session: &SessionRecord) -> bool {
        session.execution_node_id == EMBEDDED_NODE_ID
            && self.queue_priority.embedded_port().is_some()
    }

    /// Protect embedded User enqueue with a confirmed hold before ACK:
    /// 1. Under `publish_lock`, mark the Session dirty (cancellation & lost-reply safety) and
    ///    publish `queue_held = true` with the current pending User count.
    /// 2. On confirmed hold, synchronously insert via `message_queue.add` while still holding
    ///    `publish_lock` (no await gap, no detached mutation, caller guards stay valid).
    /// 3. Drop `publish_lock`, then best-effort publish the actual snapshot (`queue_held = false`).
    ///    A confirmed hold already guarantees priority, so a transient failure on release preserves
    ///    the successful enqueue and leaves the dirty marker for bounded recovery.
    pub(crate) async fn enqueue_embedded_user_message(
        &self,
        session: &SessionRecord,
        input: AgentUserInput,
    ) -> TalosResult<MessageQueue> {
        let Some(port) = self.queue_priority.embedded_port() else {
            return self.message_queue.add(&session.id, input);
        };
        let add_result = {
            let _guard = self.queue_priority.inner.publish_lock.lock().await;
            self.queue_priority.mark_dirty(&session.id);
            let owner_epoch = self
                .queue_priority
                .ensure_epoch_locked(port.as_ref())
                .await?;
            let generation = self
                .execution
                .sessions
                .product_history_generation(&session.id)
                .await?;
            let current_count = pending_user_count(&self.message_queue, &session.id)?;
            let revision = self.queue_priority.next_revision();
            port.publish_session_queue_priority(SessionQueuePriorityUpdate {
                session_id: session.id.clone(),
                generation,
                owner_id: self.queue_priority.owner_id().to_owned(),
                owner_epoch,
                revision,
                pending_user_count: current_count,
                queue_held: true,
            })
            .await?;
            self.message_queue.add(&session.id, input)
        };
        self.publish_session_queue_priority_best_effort(session)
            .await;
        add_result
    }

    pub(crate) fn mark_session_queue_priority_dirty(&self, session: &SessionRecord) {
        self.queue_priority.mark_dirty_for_session(session);
    }

    pub(crate) fn mark_session_queue_priority_dirty_by_id(&self, session_id: &str) {
        if self.queue_priority.embedded_port().is_some() {
            self.queue_priority.mark_dirty(session_id);
        }
    }

    pub(crate) async fn publish_session_queue_priority_best_effort(&self, session: &SessionRecord) {
        self.queue_priority
            .publish_best_effort(session, &self.execution.sessions, &self.message_queue)
            .await;
    }

    pub(crate) async fn publish_session_queue_priority_by_id_best_effort(
        &self,
        session_id: &str,
    ) -> bool {
        if self.queue_priority.embedded_port().is_none() {
            return false;
        }
        let dirty_watermark = self.queue_priority.dirty_watermark();
        match self.execution.sessions.load_record(session_id).await {
            Ok(Some(session)) => {
                if session.execution_node_id != EMBEDDED_NODE_ID {
                    self.queue_priority
                        .clear_dirty_up_to_for_session(session_id, dirty_watermark);
                    return false;
                }
                self.queue_priority
                    .publish_best_effort(&session, &self.execution.sessions, &self.message_queue)
                    .await
            }
            Ok(None) => {
                self.queue_priority
                    .clear_dirty_up_to_for_session(session_id, dirty_watermark);
                true
            }
            Err(error) => {
                self.queue_priority.mark_dirty(session_id);
                talos_logging::report_error(&error);
                false
            }
        }
    }

    /// Retry a dirty priority publication for one Session only (keeps dispatch O(1)).
    pub(crate) async fn flush_session_queue_priority_if_dirty(&self, session_id: &str) {
        if self.queue_priority.embedded_port().is_none()
            || !self.queue_priority.is_dirty(session_id)
        {
            return;
        }
        self.publish_session_queue_priority_by_id_best_effort(session_id)
            .await;
    }

    /// Product-side bounded recovery for embedded Sessions with pending User input or dirty
    /// priority publications. Independent of installed automation, respects scan scope for
    /// dispatch, cancellation boundaries, and stopping state, and never replays a lost Loop.
    ///
    /// Dirty priority cleanup is metadata-only and runs in bounded batches even after
    /// `SessionScanScope::Selected` switches away so stale priority markers never wedge
    /// other producers; only actual Turn dispatch is limited by the selected scan scope.
    pub(crate) async fn recover_embedded_session_queues(&self) -> TalosResult<usize> {
        if self.execution.delivery_is_stopping() || self.queue_priority.embedded_port().is_none() {
            return Ok(0);
        }
        let dirty_set: HashSet<String> = self
            .queue_priority
            .take_dirty_snapshot()
            .into_iter()
            .collect();
        let dispatch_set: HashSet<String> = if self.background_scan_enabled() {
            self.message_queue
                .user_queued_sessions()
                .into_iter()
                .map(|(session_id, _)| session_id)
                .filter(|id| self.includes_session_in_scan(id))
                .collect()
        } else {
            HashSet::new()
        };
        let candidates: BTreeSet<String> = dirty_set
            .iter()
            .chain(dispatch_set.iter())
            .cloned()
            .collect();
        let batch = self
            .queue_priority
            .select_recovery_batch(&candidates, MAX_EMBEDDED_QUEUE_RECOVERY_PER_SCAN);

        let mut progressed = 0usize;
        for session_id in batch {
            if self.execution.delivery_is_stopping() {
                break;
            }
            if dirty_set.contains(&session_id)
                && self
                    .publish_session_queue_priority_by_id_best_effort(&session_id)
                    .await
            {
                progressed += 1;
            }
            if !dispatch_set.contains(&session_id) || !self.includes_session_in_scan(&session_id) {
                continue;
            }
            let result: TalosResult<bool> = async {
                let Some(session) = self.execution.sessions.load_record(&session_id).await? else {
                    return Ok(false);
                };
                if session.execution_node_id != EMBEDDED_NODE_ID {
                    return Ok(false);
                }
                match self
                    .execution
                    .sessions
                    .ensure_execution_supported(&session.id)
                    .await
                {
                    Err(error) if error.is_code(ErrorCode::InvalidRequest) => return Ok(false),
                    result => result?,
                }
                let _ownership = match self.pin_session(&session.id) {
                    Ok(lease) => lease,
                    Err(error) if error.is_code(ErrorCode::SessionHeld) => return Ok(false),
                    Err(error) => return Err(error),
                };
                self.recover_if_orphan(&session).await?;
                let scope = self
                    .execution
                    .sessions
                    .build_agent_session_context(&session)
                    .await?;
                self.execution.project_worker(&scope).await?;
                Ok(self.try_dispatch_next_user(&session_id).await?.is_some())
            }
            .await;
            match result {
                Ok(true) => progressed += 1,
                Ok(false) => {}
                Err(error) => talos_logging::report_error(&error),
            }
        }
        Ok(progressed)
    }

    /// Claim a Worker-allocated durable monotonic epoch and reconcile this live owner's
    /// in-memory User queue snapshot against the cohosted embedded Worker.
    pub(crate) async fn reconcile_session_queue_owner(&self) -> TalosResult<()> {
        let Some(port) = self.queue_priority.embedded_port() else {
            return Ok(());
        };
        let _guard = self.queue_priority.inner.publish_lock.lock().await;
        let dirty_watermark = self.queue_priority.dirty_watermark();
        let owner_id = self.queue_priority.owner_id().to_owned();
        let owner_epoch = port.claim_session_queue_owner(&owner_id).await?;
        self.queue_priority.set_epoch(owner_epoch);
        let revision = self.queue_priority.next_revision();

        let counts = self.message_queue.user_queued_sessions();
        let mut entries = Vec::with_capacity(counts.len());
        for (session_id, pending_user_count) in counts {
            if pending_user_count == 0 {
                continue;
            }
            let Some(session) = self.execution.sessions.load_record(&session_id).await? else {
                continue;
            };
            if session.execution_node_id != EMBEDDED_NODE_ID {
                continue;
            }
            let generation = self
                .execution
                .sessions
                .product_history_generation(&session.id)
                .await?;
            entries.push(SessionQueuePriorityEntry {
                session_id,
                generation,
                pending_user_count,
                queue_held: false,
            });
        }

        port.reconcile_session_queue_owner(SessionQueueOwnerReconcile {
            owner_id,
            owner_epoch,
            revision,
            entries,
        })
        .await?;
        self.queue_priority.clear_dirty_up_to(dirty_watermark);
        Ok(())
    }

    /// Release this live owner's lease and markers cleanly on shutdown.
    pub(crate) async fn release_session_queue_owner(&self) -> TalosResult<()> {
        let Some(port) = self.queue_priority.embedded_port() else {
            return Ok(());
        };
        let _guard = self.queue_priority.inner.publish_lock.lock().await;
        let dirty_watermark = self.queue_priority.dirty_watermark();
        let owner_epoch = self.queue_priority.current_epoch();
        if owner_epoch == 0 {
            return Ok(());
        }
        let owner_id = self.queue_priority.owner_id().to_owned();
        port.release_session_queue_owner(&owner_id, owner_epoch)
            .await?;
        self.queue_priority.set_epoch(0);
        self.queue_priority.clear_dirty_up_to(dirty_watermark);
        Ok(())
    }

    pub(crate) async fn release_session_queue_owner_best_effort(&self) {
        if let Err(error) = self.release_session_queue_owner().await {
            talos_logging::report_error(&error);
        }
    }

    /// Observe whether an embedded Session's current generation has a pending durable delivery
    /// before preparing or submitting Loop/Goal automation.
    pub(crate) async fn has_pending_session_delivery(
        &self,
        session: &SessionRecord,
    ) -> TalosResult<bool> {
        if session.execution_node_id != EMBEDDED_NODE_ID {
            return Ok(false);
        }
        let Some(port) = self.queue_priority.embedded_port() else {
            return Ok(false);
        };
        port.has_pending_session_delivery(&session.id).await
    }

    pub(crate) fn embedded_session_delivery_port(
        &self,
    ) -> Option<Arc<dyn EmbeddedSessionDeliveryPort>> {
        self.queue_priority.embedded_port()
    }

    pub(crate) fn try_acquire_session_delivery_gate(
        &self,
        session_id: &str,
    ) -> Option<EmbeddedSessionDeliveryGuard> {
        self.queue_priority
            .embedded_port()?
            .try_acquire_session_delivery_gate(session_id)
    }
}

fn pending_user_count(
    message_queue: &SessionMessageQueueService,
    session_id: &str,
) -> TalosResult<u32> {
    let count = message_queue
        .list(session_id)?
        .messages
        .iter()
        .filter(|m| m.source == QueuedMessageSource::User)
        .count();
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

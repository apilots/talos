//! Host-side scoped remote session registry and outbound authorization sync
//! for feat-075 alternate routes (Direct and Tunnel).

use std::sync::{Arc, Mutex};

use talos_error::{ErrorCode, TalosError};
use talos_types::computer_routes::{
    HostControlUpdate, RouteBindingActivity, RouteFailureKind, RouteKind,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};
use tokio_util::sync::CancellationToken;

use crate::connections_session::ConnectionLeaseUpdate;

mod activity;
mod admission;
mod coverage;
mod reconcile;
mod state;
mod sync;
mod types;

pub use types::*;

use admission::PendingAdmissionSetup;
use state::RegistryState;

/// RAII guard for an authorized in-flight HTTP request or SSE stream.
///
/// The `cancel` token fires immediately on revocation, binding retirement,
/// epoch/incarnation change, explicit session close, or independent expiry.
pub struct AuthorizedRemoteOperation {
    principal: VerifiedRemotePrincipal,
    cancel: CancellationToken,
    deadline: Instant,
    route_session_id: String,
    state: Arc<Mutex<RegistryState>>,
}

impl AuthorizedRemoteOperation {
    pub fn principal(&self) -> &VerifiedRemotePrincipal {
        &self.principal
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

impl std::fmt::Debug for AuthorizedRemoteOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizedRemoteOperation")
            .field("route_session_id", &self.route_session_id)
            .field("principal", &self.principal)
            .field("deadline", &self.deadline)
            .finish()
    }
}

impl Drop for AuthorizedRemoteOperation {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.release_in_flight_op(&self.route_session_id);
        }
    }
}

/// Reserved pending route session admission created atomically with an
/// ingress admission gate before performing outbound Control I/O.
///
/// Dropping an uncompleted reservation cancels and tombstones the pending
/// entry so drain sampling and sync state stay consistent.
pub struct PendingRemoteSessionAdmission {
    request: Option<AdmitRemoteSessionRequest>,
    setup: Option<PendingAdmissionSetup>,
    state: Arc<Mutex<RegistryState>>,
    clock: Arc<dyn RemoteSessionClock>,
    expiry_notify: Arc<Notify>,
}

impl PendingRemoteSessionAdmission {
    pub fn pending_id(&self) -> Option<&str> {
        self.setup.as_ref().map(|setup| setup.pending_id.as_str())
    }

    fn take_for_completion(mut self) -> (AdmitRemoteSessionRequest, PendingAdmissionSetup) {
        let request = self
            .request
            .take()
            .expect("pending admission reservation already consumed");
        let setup = self
            .setup
            .take()
            .expect("pending admission reservation already consumed");
        (request, setup)
    }
}

impl Drop for PendingRemoteSessionAdmission {
    fn drop(&mut self) {
        if let Some(setup) = self.setup.take() {
            let now_mono = self.clock.now_monotonic();
            if let Ok(mut guard) = self.state.lock() {
                guard.cancel_pending_entry(
                    &setup.pending_id,
                    RemoteSessionError::new(
                        RouteFailureKind::AccessRevoked,
                        "Pending admission reservation was dropped before completion.",
                    ),
                );
                guard.remove_pending_with_tombstone(&setup.pending_id, now_mono);
            }
            self.expiry_notify.notify_one();
        }
    }
}

/// Host-side registry for pending and live alternate-route sessions, paired with
/// one outbound batched authorization sync task and an independent expiry task.
pub struct RemoteSessionRegistry {
    state: Arc<Mutex<RegistryState>>,
    transport: Arc<dyn RemoteControlTransport>,
    clock: Arc<dyn RemoteSessionClock>,
    wake_sync: Arc<Notify>,
    expiry_notify: Arc<Notify>,
    shutdown: CancellationToken,
    sync_task: Mutex<Option<JoinHandle<()>>>,
    expiry_task: Mutex<Option<JoinHandle<()>>>,
}

impl RemoteSessionRegistry {
    pub fn start(
        authority: HostAuthorityContext,
        transport: Arc<dyn RemoteControlTransport>,
        config: RemoteSessionConfig,
    ) -> Self {
        Self::start_with_clock(
            authority,
            transport,
            Arc::new(SystemRemoteSessionClock),
            config,
        )
    }

    pub fn start_with_clock(
        authority: HostAuthorityContext,
        transport: Arc<dyn RemoteControlTransport>,
        clock: Arc<dyn RemoteSessionClock>,
        config: RemoteSessionConfig,
    ) -> Self {
        let now_mono = clock.now_monotonic();
        let now_unix = clock.now_unix_secs();
        let state = Arc::new(Mutex::new(RegistryState::new(
            authority, config, now_mono, now_unix,
        )));
        let wake_sync = Arc::new(Notify::new());
        let expiry_notify = Arc::new(Notify::new());
        let shutdown = CancellationToken::new();

        let sync_task = tokio::spawn(sync::run_sync_loop(
            Arc::clone(&state),
            Arc::clone(&transport),
            Arc::clone(&clock),
            Arc::clone(&wake_sync),
            Arc::clone(&expiry_notify),
            shutdown.clone(),
        ));
        let expiry_task = tokio::spawn(sync::run_expiry_loop(
            Arc::clone(&state),
            Arc::clone(&clock),
            Arc::clone(&expiry_notify),
            shutdown.clone(),
        ));

        Self {
            state,
            transport,
            clock,
            wake_sync,
            expiry_notify,
            shutdown,
            sync_task: Mutex::new(Some(sync_task)),
            expiry_task: Mutex::new(Some(expiry_task)),
        }
    }

    /// Update the Host authority context (incarnation, epoch, deployment revision, lease).
    ///
    /// Changing incarnation, epoch or deployment revision immediately cancels all
    /// pending and live sessions and clears watermarks. Renewing the lease within the
    /// same incarnation advances only the lease bound.
    ///
    /// Returns `true` iff the registry accepted the authority with a live lease.
    pub fn update_authority(&self, authority: HostAuthorityContext) -> bool {
        let now_mono = self.clock.now_monotonic();
        let now_unix = self.clock.now_unix_secs();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        let accepted = guard.update_authority(authority, now_mono, now_unix);
        drop(guard);
        self.expiry_notify.notify_one();
        accepted
    }

    /// Returns `true` when the registry has fenced `host_incarnation` (for example
    /// after lease expiry or wake) and requires a fresh Host incarnation before
    /// accepting further admissions.
    pub fn requires_fresh_incarnation_for(&self, host_incarnation: &str) -> bool {
        let now_mono = self.clock.now_monotonic();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        guard.evict_expired(now_mono);
        guard.requires_fresh_authority && guard.host_incarnation == host_incarnation
    }

    /// Update the active lease for the current incarnation without changing epoch.
    pub fn update_lease(&self, lease: Option<ConnectionLeaseUpdate>) {
        let now_mono = self.clock.now_monotonic();
        let now_unix = self.clock.now_unix_secs();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        guard.update_lease(lease, now_mono, now_unix);
        drop(guard);
        self.expiry_notify.notify_one();
    }

    /// Notify the registry after Host suspend/wake so stale sessions are evicted and
    /// a fresh reconciliation completes before resuming traffic.
    pub fn notify_wake(&self) {
        let now_mono = self.clock.now_monotonic();
        let now_unix = self.clock.now_unix_secs();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        guard.mark_wake_reconciliation_required(now_mono, now_unix);
        drop(guard);
        self.expiry_notify.notify_one();
        self.wake_sync.notify_one();
    }

    /// Apply a restrictive control update delivered via push or callback.
    /// Returns `Ok(true)` when applied in sequence order (eligible for ACK),
    /// `Ok(false)` when deduplicated or a gap triggered immediate reconciliation.
    pub fn apply_control_update(
        &self,
        update: HostControlUpdate,
    ) -> Result<bool, RemoteSessionError> {
        let now_mono = self.clock.now_monotonic();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        let (acked, trigger_sync) = guard.apply_control_update(update, now_mono)?;
        drop(guard);
        if trigger_sync {
            self.wake_sync.notify_one();
        }
        self.expiry_notify.notify_one();
        Ok(acked)
    }

    /// Synchronously reserve a cancellable pending admission entry without
    /// performing Control I/O. Callers enforcing an external admission gate
    /// (such as Tunnel drain fencing) can call this while holding the gate
    /// lock, release that lock, and then drive Control I/O via
    /// [`Self::complete_pending_admission`].
    pub fn reserve_pending_admission(
        &self,
        request: AdmitRemoteSessionRequest,
    ) -> Result<PendingRemoteSessionAdmission, RemoteSessionError> {
        let now_mono = self.clock.now_monotonic();
        let setup = {
            let mut guard = self.state.lock().expect("remote session state poisoned");
            guard.begin_pending_admission(&request, now_mono)?
        };
        Ok(PendingRemoteSessionAdmission {
            request: Some(request),
            setup: Some(setup),
            state: Arc::clone(&self.state),
            clock: Arc::clone(&self.clock),
            expiry_notify: Arc::clone(&self.expiry_notify),
        })
    }

    /// Complete a previously reserved pending admission by performing outbound
    /// Control grant redemption, waiting for exact decision coverage via
    /// outbound sync, and rechecking all authority/epoch/lease invariants
    /// before publishing.
    pub async fn complete_pending_admission(
        &self,
        reservation: PendingRemoteSessionAdmission,
    ) -> Result<AdmittedRemoteSession, RemoteSessionError> {
        if !Arc::ptr_eq(&reservation.state, &self.state) {
            drop(reservation);
            return Err(RemoteSessionError::new(
                RouteFailureKind::AccessRevoked,
                "Pending admission reservation belongs to a different registry.",
            ));
        }
        let (request, setup) = reservation.take_for_completion();
        let mut drop_guard = PendingAdmissionGuard {
            registry: self,
            pending_id: setup.pending_id.clone(),
            disarmed: false,
        };
        self.expiry_notify.notify_one();
        self.wake_sync.notify_one();

        let redeem_result = tokio::select! {
            biased;
            _ = setup.cancel.cancelled() => {
                drop_guard.disarmed = true;
                return Err(self.finish_cancelled_pending(&setup.pending_id));
            }
            _ = self.shutdown.cancelled() => {
                let err = RemoteSessionError::new(
                    RouteFailureKind::LeaseUnavailableOrExpired,
                    "Host remote session registry is shutting down.",
                );
                drop_guard.disarmed = true;
                self.cancel_pending_locally(&setup.pending_id, err.clone());
                return Err(err);
            }
            result = timeout_at(
                setup.pending_deadline,
                self.transport.redeem(&setup.lease_auth, setup.redeem_request),
            ) => result,
        };

        let response = match redeem_result {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                let failure = map_transport_redeem_error(&error);
                drop_guard.disarmed = true;
                self.cancel_pending_locally(&setup.pending_id, failure.clone());
                return Err(failure);
            }
            Err(_) => {
                let failure = RemoteSessionError::new(
                    RouteFailureKind::FreshnessExpired,
                    "Grant redemption timed out before admission completed.",
                );
                drop_guard.disarmed = true;
                self.cancel_pending_locally(&setup.pending_id, failure.clone());
                return Err(failure);
            }
        };

        {
            let now_mono = self.clock.now_monotonic();
            let now_unix = self.clock.now_unix_secs();
            let mut guard = self.state.lock().expect("remote session state poisoned");
            if let Err(error) = guard.attach_redeemed_decision(
                &setup.pending_id,
                &request,
                response,
                now_mono,
                now_unix,
            ) {
                drop_guard.disarmed = true;
                guard.remove_pending_with_tombstone(&setup.pending_id, now_mono);
                drop(guard);
                self.expiry_notify.notify_one();
                return Err(error);
            }
        }
        self.expiry_notify.notify_one();
        self.wake_sync.notify_one();

        loop {
            let notified = setup.notify.notified();
            {
                let now_mono = self.clock.now_monotonic();
                let mut guard = self.state.lock().expect("remote session state poisoned");
                if let Some(result) = guard.try_publish_pending(&setup.pending_id, now_mono) {
                    drop_guard.disarmed = true;
                    drop(guard);
                    self.expiry_notify.notify_one();
                    return result;
                }
            }

            tokio::select! {
                biased;
                _ = setup.cancel.cancelled() => {
                    drop_guard.disarmed = true;
                    return Err(self.finish_cancelled_pending(&setup.pending_id));
                }
                _ = self.shutdown.cancelled() => {
                    let error = RemoteSessionError::new(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Host remote session registry is shutting down.",
                    );
                    drop_guard.disarmed = true;
                    self.cancel_pending_locally(&setup.pending_id, error.clone());
                    return Err(error);
                }
                _ = tokio::time::sleep_until(setup.pending_deadline) => {
                    let error = RemoteSessionError::new(
                        RouteFailureKind::FreshnessExpired,
                        "Timed out waiting for covering authorization sync before session publish.",
                    );
                    drop_guard.disarmed = true;
                    self.cancel_pending_locally(&setup.pending_id, error.clone());
                    return Err(error);
                }
                _ = notified => {}
            }
        }
    }

    /// Admit a new Direct or Tunnel route session: create a cancellable pending entry,
    /// redeem the single-use grant, wait for exact decision coverage via outbound sync,
    /// and recheck all bindings under the serialization lock before publishing.
    pub async fn admit_session(
        &self,
        request: AdmitRemoteSessionRequest,
    ) -> Result<AdmittedRemoteSession, RemoteSessionError> {
        let reservation = self.reserve_pending_admission(request)?;
        self.complete_pending_admission(reservation).await
    }

    /// Authorize an incoming HTTP request or SSE stream against a live route session.
    pub fn authorize_request(
        &self,
        request: AuthorizeOperationRequest<'_>,
    ) -> Result<AuthorizedRemoteOperation, RemoteSessionError> {
        let now_mono = self.clock.now_monotonic();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        let (principal, cancel, deadline) = guard.authorize_request(request, now_mono)?;
        Ok(AuthorizedRemoteOperation {
            principal,
            cancel,
            deadline,
            route_session_id: request.route_session_id.to_owned(),
            state: Arc::clone(&self.state),
        })
    }

    /// Close a live route session and cancel any active streams bound to it.
    pub fn close_session(&self, route_session_id: &str) -> bool {
        let mut guard = self.state.lock().expect("remote session state poisoned");
        let closed = guard.close_session(route_session_id);
        drop(guard);
        if closed {
            self.expiry_notify.notify_one();
        }
        closed
    }

    /// Current per-binding pending and live work counters across Direct and Tunnel.
    pub fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        self.state
            .lock()
            .expect("remote session state poisoned")
            .binding_activities()
    }

    /// Activity counter for one exact route binding (returns zero counts when idle).
    pub fn binding_activity(
        &self,
        route_id: &str,
        kind: RouteKind,
        binding_revision: u64,
    ) -> RouteBindingActivity {
        self.state
            .lock()
            .expect("remote session state poisoned")
            .binding_activity(route_id, kind, binding_revision)
    }

    /// Returns true if any pending admission or live session currently requires fast sync.
    pub fn has_active_work(&self) -> bool {
        self.state
            .lock()
            .expect("remote session state poisoned")
            .has_active_work()
    }

    /// Stop background sync and expiry tasks and cancel all pending and live sessions.
    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        {
            let mut guard = self.state.lock().expect("remote session state poisoned");
            guard.cancel_all(RemoteSessionError::new(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Host remote session registry shut down.",
            ));
        }
        self.wake_sync.notify_one();
        self.expiry_notify.notify_one();

        let sync_handle = self.sync_task.lock().expect("sync task poisoned").take();
        if let Some(handle) = sync_handle {
            let _ = handle.await;
        }
        let expiry_handle = self
            .expiry_task
            .lock()
            .expect("expiry task poisoned")
            .take();
        if let Some(handle) = expiry_handle {
            let _ = handle.await;
        }
    }

    fn finish_cancelled_pending(&self, pending_id: &str) -> RemoteSessionError {
        let now_mono = self.clock.now_monotonic();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        let error = guard.take_pending_cancellation_error(pending_id);
        guard.remove_pending_with_tombstone(pending_id, now_mono);
        drop(guard);
        self.expiry_notify.notify_one();
        error
    }

    fn cancel_pending_locally(&self, pending_id: &str, error: RemoteSessionError) {
        let now_mono = self.clock.now_monotonic();
        let mut guard = self.state.lock().expect("remote session state poisoned");
        guard.cancel_pending_entry(pending_id, error);
        guard.remove_pending_with_tombstone(pending_id, now_mono);
        drop(guard);
        self.expiry_notify.notify_one();
    }
}

struct PendingAdmissionGuard<'a> {
    registry: &'a RemoteSessionRegistry,
    pending_id: String,
    disarmed: bool,
}

impl Drop for PendingAdmissionGuard<'_> {
    fn drop(&mut self) {
        if !self.disarmed {
            self.registry.cancel_pending_locally(
                &self.pending_id,
                RemoteSessionError::new(
                    RouteFailureKind::AccessRevoked,
                    "Pending admission future was dropped before completion.",
                ),
            );
        }
    }
}

impl crate::connector_supervisor::RouteActivitySource for RemoteSessionRegistry {
    fn binding_activities(&self) -> Vec<RouteBindingActivity> {
        RemoteSessionRegistry::binding_activities(self)
    }

    fn on_authority_accepted(&self, authority: HostAuthorityContext) -> bool {
        self.update_authority(authority)
    }

    fn requires_fresh_incarnation_for(&self, host_incarnation: &str) -> bool {
        RemoteSessionRegistry::requires_fresh_incarnation_for(self, host_incarnation)
    }

    fn on_lease_invalidated(&self) {
        self.update_lease(None);
    }

    fn on_wake(&self) {
        self.notify_wake();
    }
}

impl Drop for RemoteSessionRegistry {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Ok(mut guard) = self.state.lock() {
            guard.cancel_all(RemoteSessionError::new(
                RouteFailureKind::LeaseUnavailableOrExpired,
                "Host remote session registry dropped.",
            ));
        }
        self.wake_sync.notify_one();
        self.expiry_notify.notify_one();
    }
}

fn map_transport_redeem_error(error: &TalosError) -> RemoteSessionError {
    let kind = match error.error_code() {
        ErrorCode::Unauthenticated => RouteFailureKind::Unauthenticated,
        ErrorCode::PermissionDenied => RouteFailureKind::AccessRevoked,
        ErrorCode::ResourceExpired => RouteFailureKind::GrantInvalidOrConsumed,
        ErrorCode::Conflict => RouteFailureKind::StaleAuthorityEpoch,
        ErrorCode::Timeout | ErrorCode::ServiceUnavailable => RouteFailureKind::FreshnessExpired,
        _ => RouteFailureKind::GrantInvalidOrConsumed,
    };
    RemoteSessionError::new(kind, error.to_api_error().message)
}

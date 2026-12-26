//! One execution boundary shared by every Turn ingress, maintenance operation,
//! and local execution runtime. Only a small causal marker fences ingress;
//! complete execution facts stay in the execution journal.
use super::{BoundSession, SessionMaintenance};
use agent_protocol::{AgentSessionContext, SessionExecutionState, SessionHistoryCursor};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentProviderKind, AgentTurnRef};
use tokio::sync::watch;

mod marker;

tokio::task_local! {
    static TURN_TOKEN: u64;
    static MAINTENANCE_TOKEN: u64;
}

pub(crate) async fn with_turn_token<F: std::future::Future>(token: u64, future: F) -> F::Output {
    TURN_TOKEN.scope(token, future).await
}

pub(crate) async fn with_maintenance_token<F: std::future::Future>(
    token: u64,
    future: F,
) -> F::Output {
    MAINTENANCE_TOKEN.scope(token, future).await
}

pub(crate) async fn with_optional_maintenance_token<F: std::future::Future>(
    token: Option<u64>,
    future: F,
) -> F::Output {
    match token {
        Some(token) => MAINTENANCE_TOKEN.scope(token, future).await,
        None => future.await,
    }
}

pub(crate) fn current_turn_token() -> Option<u64> {
    TURN_TOKEN.try_with(|token| *token).ok()
}

pub(crate) fn current_maintenance_token() -> Option<u64> {
    MAINTENANCE_TOKEN.try_with(|token| *token).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    binding: Binding,
    // Keep the private marker storage key stable; this is a naming change only.
    #[serde(rename = "head")]
    history_cursor: SessionHistoryCursor,
    coordinator_id: String,
    active: Option<AgentTurnRef>,
    cleanup_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<PendingCleanup>,
}

/// The containing marker supplies the immutable binding and original history cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingCleanup {
    id: String,
    operation: CleanupOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completion: Option<Box<CleanupReceipt>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupReceipt {
    id: String,
    session_id: String,
    operation: CleanupOperation,
    binding: Binding,
    cursor: SessionHistoryCursor,
    active: Option<AgentTurnRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CleanupOperation {
    Session(SessionMaintenance),
    Dream,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    provider_kind: AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bound_agent_id: Option<String>,
    workspace_id: String,
    user_id: String,
}

impl From<&AgentSessionContext> for Binding {
    fn from(context: &AgentSessionContext) -> Self {
        Self {
            provider_kind: context.provider_kind,
            bound_agent_id: context.bound_agent_id.clone(),
            workspace_id: context.workspace.workspace_id.clone(),
            user_id: context.workspace.user_id.clone(),
        }
    }
}

#[derive(Debug)]
struct ActiveReservation {
    marker: Marker,
    token: u64,
    consuming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IngressKind {
    Turn {
        identity: AgentTurnRef,
        admission: RunAdmission,
    },
    Maintenance,
    Retry(PendingCleanup),
}

#[derive(Debug)]
struct IngressLock {
    token: u64,
    kind: IngressKind,
    notify: watch::Sender<()>,
    handed_off: bool,
}

#[derive(Debug, Default)]
struct State {
    reservations: HashMap<String, ActiveReservation>,
    ingress: HashMap<String, IngressLock>,
    configuration_reserved: bool,
    configuration_token: Option<u64>,
    bindings: HashMap<String, Weak<BoundSession>>,
}

impl State {
    fn live_binding(&self, session_id: &str) -> Option<Arc<BoundSession>> {
        self.bindings.get(session_id).and_then(Weak::upgrade)
    }

    fn is_locally_reserved(&self, session_id: &str) -> bool {
        self.reservations.contains_key(session_id) || self.ingress.contains_key(session_id)
    }
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct SessionGate {
    root: Option<PathBuf>,
    state: Arc<Mutex<State>>,
    next_token: Arc<AtomicU64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunAdmission {
    NewTurn,
    Continuation,
}

enum Maintenance {
    Idle(SessionHistoryCursor),
    Binding(SessionHistoryCursor),
    ForkSource,
    ForkTarget,
    Reflection,
}

#[derive(Debug)]
pub(crate) struct Reservation {
    gate: SessionGate,
    session_id: Option<String>,
    token: u64,
    consumed: bool,
    previous_marker: Option<Marker>,
    pub(crate) execution: Option<Arc<BoundSession>>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.gate.lock_state();
        let Some(session_id) = &self.session_id else {
            if state.configuration_token == Some(self.token) {
                state.configuration_reserved = false;
                state.configuration_token = None;
            }
            return;
        };
        let owned = state
            .reservations
            .get(session_id)
            .is_some_and(|active| active.token == self.token);
        if !owned {
            return;
        }
        state.reservations.remove(session_id);
        if !self.consumed {
            let restored = match self.previous_marker.take() {
                Some(marker) => self.gate.save(session_id, &marker),
                None => self.gate.remove_marker(session_id),
            };
            if let Err(error) = restored {
                talos_logging::report_error(&error);
            }
        }
    }
}

impl Reservation {
    pub(crate) fn rollback(mut self) {
        self.consumed = false;
    }

    pub(crate) fn consuming(&mut self, identity: &AgentTurnRef) -> TalosResult<()> {
        self.gate
            .consuming(identity, self.token, self.execution.as_ref())?;
        self.consumed = true;
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct IngressReservation {
    gate: SessionGate,
    session_id: String,
    token: u64,
    released: bool,
}

impl IngressReservation {
    pub(crate) fn token(&self) -> u64 {
        self.token
    }

    pub(crate) fn release_if_handed_off(&mut self) {
        let mut state = self.gate.lock_state();
        if state
            .ingress
            .get(&self.session_id)
            .is_some_and(|lock| lock.token == self.token && lock.handed_off)
        {
            state.ingress.remove(&self.session_id);
            self.released = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn try_release_with_token(&mut self, token: u64) -> bool {
        let mut state = self.gate.lock_state();
        if state
            .ingress
            .get(&self.session_id)
            .is_some_and(|lock| lock.token == token)
        {
            state.ingress.remove(&self.session_id);
            self.released = true;
            true
        } else {
            false
        }
    }
}

impl Drop for IngressReservation {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let mut state = self.gate.lock_state();
        if state
            .ingress
            .get(&self.session_id)
            .is_some_and(|lock| lock.token == self.token)
        {
            state.ingress.remove(&self.session_id);
        }
    }
}

impl SessionGate {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: Some(root),
            state: Arc::new(Mutex::new(State::default())),
            next_token: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(crate) fn ephemeral() -> Self {
        Self {
            root: None,
            state: Arc::new(Mutex::new(State::default())),
            next_token: Arc::new(AtomicU64::new(1)),
        }
    }

    #[cfg(test)]
    pub(crate) fn shares_state(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    fn allocate_token(&self) -> u64 {
        self.next_token.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn next_operation_token(&self) -> u64 {
        self.allocate_token()
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("Execution Session gate lock")
    }

    pub(crate) fn is_reserved(&self, session_id: &str) -> bool {
        let state = self.lock_state();
        state.configuration_reserved || state.is_locally_reserved(session_id)
    }

    #[cfg(test)]
    pub(crate) fn is_turn_active(&self, identity: &AgentTurnRef) -> bool {
        let state = self.lock_state();
        if state
            .ingress
            .get(&identity.session_id)
            .is_some_and(|lock| {
                matches!(&lock.kind, IngressKind::Turn { identity: active, .. } if active == identity)
            })
        {
            return true;
        }
        state
            .reservations
            .get(&identity.session_id)
            .is_some_and(|active| active.marker.active.as_ref() == Some(identity))
    }

    /// The sender drops on admission handoff or rejection, before the Turn runs to completion.
    pub(crate) async fn wait_for_admission(&self, session_id: &str) {
        let mut pending = {
            let state = self.lock_state();
            match state.ingress.get(session_id) {
                Some(lock) if matches!(lock.kind, IngressKind::Turn { .. }) => {
                    lock.notify.subscribe()
                }
                _ => return,
            }
        };
        let _ = pending.changed().await;
    }

    pub(crate) fn reserve_turn_ingress(
        &self,
        identity: &AgentTurnRef,
        admission: RunAdmission,
    ) -> TalosResult<IngressReservation> {
        if identity.session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        let mut state = self.lock_state();
        if state.configuration_reserved || state.is_locally_reserved(&identity.session_id) {
            return Err(busy());
        }
        if let Some(marker) = self.load(&state, &identity.session_id)? {
            match admission {
                RunAdmission::NewTurn => {
                    if !marker.cleanup_confirmed {
                        return Err(cleanup_unconfirmed());
                    }
                    if marker.active.is_some() {
                        return Err(busy());
                    }
                }
                RunAdmission::Continuation => {
                    if !marker.cleanup_confirmed && marker.active.as_ref() != Some(identity) {
                        return Err(cleanup_unconfirmed());
                    }
                    if let Some(active) = &marker.active {
                        if active != identity {
                            return Err(busy());
                        }
                    } else if marker.history_cursor.completed_turn_id.as_deref()
                        == Some(identity.turn_id.as_str())
                    {
                        return Err(conflict());
                    }
                }
            }
        }
        let token = self.allocate_token();
        state.ingress.insert(
            identity.session_id.clone(),
            IngressLock {
                token,
                kind: IngressKind::Turn {
                    identity: identity.clone(),
                    admission,
                },
                notify: watch::channel(()).0,
                handed_off: false,
            },
        );
        Ok(IngressReservation {
            gate: self.clone(),
            session_id: identity.session_id.clone(),
            token,
            released: false,
        })
    }

    pub(crate) fn reserve_maintenance_ingress(
        &self,
        session_id: &str,
    ) -> TalosResult<IngressReservation> {
        let token = self.allocate_token();
        self.reserve_maintenance_with_token(session_id, token, None)
    }

    pub(crate) fn reserve_native_history_ingress(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<IngressReservation>> {
        if session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        let mut state = self.lock_state();
        if state.configuration_reserved || state.reservations.contains_key(session_id) {
            return Err(busy());
        }
        if let Some(ingress) = state.ingress.get(session_id) {
            let matched = matches!(ingress.kind, IngressKind::Maintenance)
                && current_maintenance_token() == Some(ingress.token);
            if !matched {
                return Err(busy());
            }
            if let Some(marker) = self.load(&state, session_id)? {
                if marker.active.is_some() {
                    return Err(busy());
                }
                if !marker.cleanup_confirmed {
                    return Err(cleanup_unconfirmed());
                }
            }
            return Ok(None);
        }
        if let Some(marker) = self.load(&state, session_id)? {
            if marker.active.is_some() {
                return Err(busy());
            }
            if !marker.cleanup_confirmed {
                return Err(cleanup_unconfirmed());
            }
        }
        let token = self.allocate_token();
        state.ingress.insert(
            session_id.to_owned(),
            IngressLock {
                token,
                kind: IngressKind::Maintenance,
                notify: watch::channel(()).0,
                handed_off: false,
            },
        );
        Ok(Some(IngressReservation {
            gate: self.clone(),
            session_id: session_id.to_owned(),
            token,
            released: false,
        }))
    }

    pub(crate) fn reserve_maintenance_pair(
        &self,
        first_id: &str,
        second_id: &str,
    ) -> TalosResult<(IngressReservation, IngressReservation)> {
        if first_id.is_empty() || second_id.is_empty() || first_id == second_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        let (min_id, max_id) = if first_id < second_id {
            (first_id, second_id)
        } else {
            (second_id, first_id)
        };
        let mut state = self.lock_state();
        if state.configuration_reserved {
            return Err(busy());
        }
        for session_id in [min_id, max_id] {
            if state.is_locally_reserved(session_id) {
                return Err(busy());
            }
            if let Some(marker) = self.load(&state, session_id)? {
                if marker.active.is_some() {
                    return Err(busy());
                }
                if !marker.cleanup_confirmed {
                    return Err(cleanup_unconfirmed());
                }
            }
        }
        let token = self.allocate_token();
        for session_id in [min_id, max_id] {
            state.ingress.insert(
                session_id.to_owned(),
                IngressLock {
                    token,
                    kind: IngressKind::Maintenance,
                    notify: watch::channel(()).0,
                    handed_off: false,
                },
            );
        }
        Ok((
            IngressReservation {
                gate: self.clone(),
                session_id: min_id.to_owned(),
                token,
                released: false,
            },
            IngressReservation {
                gate: self.clone(),
                session_id: max_id.to_owned(),
                token,
                released: false,
            },
        ))
    }

    pub(crate) fn reserve_maintenance_with_token(
        &self,
        session_id: &str,
        token: u64,
        retry: Option<SessionMaintenance>,
    ) -> TalosResult<IngressReservation> {
        if session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        let mut state = self.lock_state();
        if state.configuration_reserved || state.is_locally_reserved(session_id) {
            return Err(busy());
        }
        let mut kind = IngressKind::Maintenance;
        if let Some(marker) = self.load(&state, session_id)? {
            if marker.active.is_some() {
                return Err(busy());
            }
            if !marker.cleanup_confirmed {
                // A cold Close has no handle to prove release. Only Kernel can redo
                // destructive maintenance without opening a native Session.
                if marker.binding.provider_kind != AgentProviderKind::Kernel
                    || !matches!(
                        retry,
                        Some(SessionMaintenance::Clear | SessionMaintenance::Retire)
                    )
                {
                    return Err(cleanup_unconfirmed());
                }
                let pending = marker
                    .pending
                    .filter(|pending| {
                        Some(pending.operation) == retry.map(CleanupOperation::Session)
                    })
                    .ok_or_else(cleanup_unconfirmed)?;
                kind = IngressKind::Retry(pending);
            }
        }
        state.ingress.insert(
            session_id.to_owned(),
            IngressLock {
                token,
                kind,
                notify: watch::channel(()).0,
                handed_off: false,
            },
        );
        Ok(IngressReservation {
            gate: self.clone(),
            session_id: session_id.to_owned(),
            token,
            released: false,
        })
    }

    fn reservation(
        &self,
        session_id: Option<String>,
        token: u64,
        consumed: bool,
        previous_marker: Option<Marker>,
    ) -> Reservation {
        Reservation {
            gate: self.clone(),
            execution: None,
            session_id,
            token,
            consumed,
            previous_marker,
        }
    }

    /// Reject queue insertion while configuration changes exclude admission.
    pub(crate) fn with_queue_write<T>(
        &self,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        if self.lock_state().configuration_reserved {
            return Err(busy());
        }
        operation()
    }

    /// Configuration changes exclude every unfinished Session, including waiting
    /// continuations and recovery markers loaded after a runtime restart.
    pub(crate) fn reserve_configuration(&self) -> TalosResult<Reservation> {
        self.reserve_exclusive(true)
    }

    pub(crate) fn reserve_exclusive(&self, invalidate_bindings: bool) -> TalosResult<Reservation> {
        let mut state = self.lock_state();
        if state.configuration_reserved
            || !state.reservations.is_empty()
            || !state.ingress.is_empty()
        {
            return Err(busy());
        }
        self.visit_markers(|marker| {
            if marker.active.is_some() || !marker.cleanup_confirmed {
                return Err(busy());
            }
            Ok(())
        })?;
        let token = self.allocate_token();
        state.configuration_reserved = true;
        state.configuration_token = Some(token);
        if invalidate_bindings {
            state.bindings.clear();
        }
        Ok(self.reservation(None, token, true, None))
    }

    pub(crate) fn bind_session(
        &self,
        binding_context: BoundSession,
    ) -> TalosResult<Arc<BoundSession>> {
        let context = &binding_context.context.session;
        let mut state = self.lock_state();
        if state.configuration_reserved {
            return Err(busy());
        }
        if let Some(marker) = self.load(&state, &context.session_id)? {
            binding(&marker, context)?;
            if marker.active.is_some() && marker.coordinator_id != binding_context.peer {
                return Err(conflict());
            }
        }
        if let Some(current) = state.live_binding(&context.session_id) {
            if Binding::from(&current.context.session) != Binding::from(context)
                || current.owner != binding_context.owner
            {
                return Err(conflict());
            }
            if current.context == binding_context.context && current.peer == binding_context.peer {
                return Ok(current);
            }
        }
        let binding = Arc::new(binding_context);
        state
            .bindings
            .retain(|_, previously_bound| previously_bound.strong_count() != 0);
        state.bindings.insert(
            binding.context.session.session_id.clone(),
            Arc::downgrade(&binding),
        );
        Ok(binding)
    }

    pub(crate) fn active_binding(&self, session_id: &str) -> TalosResult<Arc<BoundSession>> {
        self.lock_state()
            .live_binding(session_id)
            .ok_or_else(TalosError::authorization_denied)
    }

    pub(crate) fn restore_binding(
        &self,
        rejected: &Arc<BoundSession>,
        previous: &Arc<BoundSession>,
    ) {
        let mut state = self.lock_state();
        if Self::check_binding(&state, rejected).is_ok() {
            state.bindings.insert(
                previous.context.session.session_id.clone(),
                Arc::downgrade(previous),
            );
        }
    }

    pub(crate) fn ensure_current(&self, binding: &Arc<BoundSession>) -> TalosResult<()> {
        Self::check_binding(&self.lock_state(), binding)
    }

    fn check_binding(state: &State, binding: &Arc<BoundSession>) -> TalosResult<()> {
        if state
            .bindings
            .get(&binding.context.session.session_id)
            .is_some_and(|current| current.ptr_eq(&Arc::downgrade(binding)))
        {
            Ok(())
        } else {
            Err(conflict())
        }
    }
}

fn cleanup_unconfirmed() -> TalosError {
    TalosError::new(
        ErrorCode::RunCleanupUnconfirmed,
        "Agent Turn cleanup is not confirmed by this node instance",
    )
}

fn binding(marker: &Marker, context: &AgentSessionContext) -> TalosResult<()> {
    if marker.binding != Binding::from(context) {
        Err(conflict())
    } else {
        Ok(())
    }
}

fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Session execution boundary does not match the bound runtime",
    )
}

fn busy() -> TalosError {
    TalosError::new(
        ErrorCode::ActiveTurnRunning,
        "Session is reserved or active in this runtime",
    )
}

fn io_error(error: std::io::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Execution marker could not be persisted",
        error,
    )
}

// A fresh operation ID is shared with the Harness RunControl. Only the
// matching invocation can attest to a completed Provider phase.
tokio::task_local! {
    static CLEANUP_CALL: CleanupCall;
}

struct CleanupCall {
    session_id: String,
    id: String,
    completed: std::cell::Cell<Option<CleanupOperation>>,
}

impl CleanupCall {
    async fn run<T>(
        receipt: &CleanupReceipt,
        future: impl std::future::Future<Output = T>,
    ) -> (T, bool) {
        let call = Self {
            session_id: receipt.session_id.clone(),
            id: receipt.id.clone(),
            completed: std::cell::Cell::new(None),
        };
        CLEANUP_CALL
            .scope(call, async {
                let result = future.await;
                (
                    result,
                    CLEANUP_CALL.with(|call| call.completed.get() == Some(receipt.operation)),
                )
            })
            .await
    }
}

pub(super) fn cleanup_operation_id(session_id: &str) -> Option<String> {
    CLEANUP_CALL
        .try_with(|call| (call.session_id == session_id).then(|| call.id.clone()))
        .ok()
        .flatten()
}

pub(super) fn provider_cleanup_completed(session_id: &str, id: &str, phase: CleanupOperation) {
    let _ = CLEANUP_CALL.try_with(|call| {
        if call.session_id == session_id && call.id == id {
            use CleanupOperation::{Dream, Session};
            use SessionMaintenance::{Clear, Close, Retire};
            call.completed.set(match (call.completed.get(), phase) {
                (None, Session(Clear | Close) | Dream) => Some(phase),
                (Some(Session(Clear)), Session(Close)) => Some(Session(Retire)),
                _ => None,
            });
        }
    });
}

#[cfg(test)]
#[path = "session_gate_tests.rs"]
mod tests;

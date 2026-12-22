//! One Worker boundary shared by every Harness and transport. Only a small
//! causal marker fences ingress; complete execution facts stay in the Worker journal.
//! Local work holds only its trusted execution context, never a transport credential.
use agent_protocol::{AgentSessionContext, SessionExecutionState, SessionHistoryCursor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::AgentTurnRef;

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
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    agent_id: String,
    workspace_id: String,
    user_id: String,
}
impl From<&AgentSessionContext> for Binding {
    fn from(context: &AgentSessionContext) -> Self {
        Self {
            agent_id: context.agent_id.clone(),
            workspace_id: context.workspace.workspace_id.clone(),
            user_id: context.workspace.user_id.clone(),
        }
    }
}
#[derive(Debug, Default)]
struct State {
    reservations: HashMap<String, Marker>,
    configuration_reserved: bool,
    bindings: HashMap<String, std::sync::Weak<super::BoundSession>>,
}
#[derive(Debug, Clone)]
pub(super) struct SessionGate {
    root: PathBuf,
    state: Arc<Mutex<State>>,
}
#[derive(Clone, Copy)]
pub(super) enum RunAdmission {
    NewTurn,
    Continuation,
}
enum Maintenance {
    Idle(SessionHistoryCursor),
    Binding(SessionHistoryCursor),
    ForkTarget,
    Reflection,
}
#[derive(Debug)]
pub(super) struct Reservation {
    gate: SessionGate,
    session_id: Option<String>,
    consumed: bool,
    previous_marker: Option<Marker>,
    pub(super) execution: Option<Arc<super::BoundSession>>,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().expect("Worker Session gate lock");
        let Some(session_id) = &self.session_id else {
            state.configuration_reserved = false;
            return;
        };
        state.reservations.remove(session_id);
        if !self.consumed {
            let restored = if let Some(marker) = self.previous_marker.take() {
                self.gate.save(session_id, &marker)
            } else {
                talos_fs::remove_file(&self.gate.path(session_id)).and_then(|()| {
                    std::fs::File::open(&self.gate.root)
                        .and_then(|directory| directory.sync_all())
                        .map_err(io_error)
                })
            };
            if let Err(error) = restored {
                talos_logging::report_error(&error);
            }
        }
    }
}
impl Reservation {
    pub(super) fn rollback(mut self) {
        self.consumed = false;
    }

    pub(super) fn consuming(&mut self, identity: &AgentTurnRef) -> TalosResult<()> {
        self.gate.consuming(identity, self.execution.as_ref())?;
        self.consumed = true;
        Ok(())
    }
}
impl super::ExecutionEngine {
    pub(crate) fn queue_binding(&self, id: &str) -> Option<Arc<super::BoundSession>> {
        self.session_gate.active_binding(id).ok()
    }

    // Restore only our own candidate. A concurrent replacement must win.
    pub(crate) fn restore_queue_binding(
        &self,
        rejected: &Arc<super::BoundSession>,
        previous: &Arc<super::BoundSession>,
    ) {
        let mut state = self
            .session_gate
            .state
            .lock()
            .expect("Worker Session gate lock");
        if SessionGate::check_binding(&state, rejected).is_ok() {
            state.bindings.insert(
                previous.context.session.session_id.clone(),
                Arc::downgrade(previous),
            );
        }
    }
}

impl SessionGate {
    /// Serialize capacity changes with the final idle-sleep check.
    pub(super) fn with_queue_write<T>(
        &self,
        operation: impl FnOnce() -> TalosResult<T>,
    ) -> TalosResult<T> {
        let state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved {
            return Err(busy());
        }
        operation()
    }

    /// Configuration changes exclude every unfinished Session, including waiting
    /// continuations and recovery markers loaded after a Worker restart.
    pub(super) fn reserve_configuration(&self) -> TalosResult<Reservation> {
        self.reserve_exclusive(true)
    }

    pub(super) fn reserve_exclusive(&self, invalidate_bindings: bool) -> TalosResult<Reservation> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved || !state.reservations.is_empty() {
            return Err(busy());
        }
        self.visit_markers(|marker| {
            if marker.active.is_some() || !marker.cleanup_confirmed {
                return Err(busy());
            }
            Ok(())
        })?;
        state.configuration_reserved = true;
        if invalidate_bindings {
            state.bindings.clear();
        }
        Ok(Reservation {
            gate: self.clone(),
            execution: None,
            session_id: None,
            consumed: true,
            previous_marker: None,
        })
    }

    fn decode_marker(bytes: &[u8]) -> TalosResult<Marker> {
        serde_json::from_slice(bytes).map_err(|error| {
            TalosError::internal_with_source(
                "Worker execution marker is invalid; recovery is required.",
                error,
            )
        })
    }

    fn visit_markers(&self, mut visit: impl FnMut(Marker) -> TalosResult<()>) -> TalosResult<()> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(error)),
        };
        for entry in entries {
            let path = entry.map_err(io_error)?.path();
            if path.extension() == Some(std::ffi::OsStr::new("json")) {
                visit(Self::decode_marker(
                    &std::fs::read(path).map_err(io_error)?,
                )?)?;
            }
        }
        Ok(())
    }

    pub(super) fn active_sessions(&self) -> TalosResult<Vec<AgentSessionContext>> {
        let _state = self.state.lock().expect("Worker Session gate lock");
        let mut sessions = Vec::new();
        self.visit_markers(|marker| {
            if let Some(turn) = marker.active {
                sessions.push(AgentSessionContext::from_saved_ids(
                    marker.binding.agent_id,
                    turn.session_id,
                    marker.binding.workspace_id,
                    marker.binding.user_id,
                ));
            }
            Ok(())
        })?;
        Ok(sessions)
    }

    pub(super) fn authorize_active(
        &self,
        agent_id: &str,
        identity: &AgentTurnRef,
        peer: &str,
    ) -> TalosResult<bool> {
        let state = self.state.lock().expect("Worker Session gate lock");
        let marker = self.load(&state, &identity.session_id)?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Agent Turn is not known to this node instance",
            )
        })?;
        if marker.binding.agent_id != agent_id
            || marker.active.as_ref() != Some(identity)
            || marker.coordinator_id != peer
        {
            return Err(conflict());
        }
        Ok(marker.cleanup_confirmed && !state.reservations.contains_key(&identity.session_id))
    }

    /// The caller has the OS Session lock. Reserve the exact stale marker so
    /// another operation in this process cannot admit or resume it during repair.
    pub(super) fn reserve_orphan(
        &self,
        context: &AgentSessionContext,
        observed: &SessionExecutionState,
        identity: &AgentTurnRef,
        owner: &talos_run_control::SessionOwner,
    ) -> TalosResult<Option<Reservation>> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved
            || state.reservations.contains_key(&context.session_id)
            || owner.holds_turn(identity)
        {
            return Ok(None);
        }
        let Some(marker) = self.load(&state, &context.session_id)? else {
            return Ok(None);
        };
        binding(&marker, context)?;
        if marker.active.as_ref() != Some(identity)
            || observed.coordinator_id.as_deref() != Some(&marker.coordinator_id)
            || observed.history_cursor != marker.history_cursor
        {
            return Ok(None);
        }
        state
            .reservations
            .insert(context.session_id.clone(), marker);
        Ok(Some(Reservation {
            gate: self.clone(),
            execution: None,
            session_id: Some(context.session_id.clone()),
            consumed: true,
            previous_marker: None,
        }))
    }

    /// The caller holds the Worker session lease. Reconcile only the marker
    /// authorized for this coordinator and exact Turn.
    pub(super) fn confirm_orphan_cleanup(
        &self,
        agent_id: &str,
        identity: &AgentTurnRef,
        peer: &str,
        can_confirm: impl FnOnce() -> bool,
    ) -> TalosResult<()> {
        let state = self.state.lock().expect("Worker Session gate lock");
        if state.reservations.contains_key(&identity.session_id) {
            return Err(cleanup_unconfirmed());
        }
        let mut marker = self
            .load(&state, &identity.session_id)?
            .ok_or_else(cleanup_unconfirmed)?;
        if marker.binding.agent_id != agent_id
            || marker.active.as_ref() != Some(identity)
            || marker.coordinator_id != peer
        {
            return Err(conflict());
        }
        if !marker.cleanup_confirmed {
            if !can_confirm() {
                return Err(cleanup_unconfirmed());
            }
            marker.cleanup_confirmed = true;
            self.save(&identity.session_id, &marker)?;
        }
        Ok(())
    }

    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            state: Arc::new(Mutex::new(State::default())),
        }
    }
    fn load(&self, state: &State, session_id: &str) -> TalosResult<Option<Marker>> {
        if session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        if let Some(marker) = state.reservations.get(session_id) {
            return Ok(Some(marker.clone()));
        }
        // Without a local reservation, another owner may have advanced the marker.
        match std::fs::read(self.path(session_id)) {
            Ok(bytes) => Self::decode_marker(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(error)),
        }
    }
    fn path(&self, id: &str) -> PathBuf {
        self.root
            .join(format!("{:x}.json", Sha256::digest(id.as_bytes())))
    }
    fn save(&self, id: &str, marker: &Marker) -> TalosResult<()> {
        talos_fs::write_json_pretty_with(
            &self.path(id),
            marker,
            talos_fs::WriteOptions {
                permissions: Some(talos_fs::FilePermissions::unix(0o600)),
                ..Default::default()
            },
        )
    }

    pub(super) fn read(&self, context: &AgentSessionContext) -> TalosResult<SessionExecutionState> {
        let state = self.state.lock().expect("Worker Session gate lock");
        match self.load(&state, &context.session_id)? {
            Some(marker) => {
                binding(&marker, context)?;
                let handoff_ready = marker.active.is_none()
                    && marker.cleanup_confirmed
                    && !state.reservations.contains_key(&context.session_id);
                Ok(SessionExecutionState {
                    history_cursor: marker.history_cursor,
                    active_turn: marker.active,
                    coordinator_id: Some(marker.coordinator_id),
                    handoff_ready,
                })
            }
            None => Ok(SessionExecutionState {
                history_cursor: SessionHistoryCursor::default(),
                active_turn: None,
                coordinator_id: None,
                handoff_ready: true,
            }),
        }
    }
    /// Called with the trusted configuration from Start or a Session operation.
    /// A Session can own queued work before its first journal event.
    pub(super) fn check_owner(
        &self,
        session: &AgentSessionContext,
        owner: Option<&str>,
    ) -> TalosResult<()> {
        // An idle or restarted Worker may have no live binding. Claimed local
        // Sessions retain their original filesystem namespace.
        let user = session.workspace.user_id.as_str();
        if owner.is_some_and(|account| account != user && !matches!(user, "anonymous" | "embedded"))
        {
            return Err(TalosError::authorization_denied());
        }
        let state = self.state.lock().expect("Worker Session gate lock");
        if let Some(marker) = self.load(&state, &session.session_id)? {
            binding(&marker, session)?;
        }
        if let Some(binding) = state
            .bindings
            .get(&session.session_id)
            .and_then(std::sync::Weak::upgrade)
        {
            if binding.owner.as_deref() != owner
                || Binding::from(&binding.context.session) != Binding::from(session)
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(())
    }

    pub(super) fn bind_session(
        &self,
        binding_context: super::BoundSession,
    ) -> TalosResult<Arc<super::BoundSession>> {
        let context = &binding_context.context.session;
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved {
            return Err(busy());
        }
        if let Some(marker) = self.load(&state, &context.session_id)? {
            binding(&marker, context)?;
            if marker.active.is_some() && marker.coordinator_id != binding_context.peer {
                return Err(conflict());
            }
        }
        if let Some(current) = state
            .bindings
            .get(&context.session_id)
            .and_then(std::sync::Weak::upgrade)
        {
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

    pub(super) fn active_binding(&self, session_id: &str) -> TalosResult<Arc<super::BoundSession>> {
        let state = self.state.lock().expect("Worker Session gate lock");
        state
            .bindings
            .get(session_id)
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(TalosError::authorization_denied)
    }

    pub(super) fn ensure_current(&self, binding: &Arc<super::BoundSession>) -> TalosResult<()> {
        let state = self.state.lock().expect("Worker Session gate lock");
        Self::check_binding(&state, binding)
    }

    fn check_binding(state: &State, binding: &Arc<super::BoundSession>) -> TalosResult<()> {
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

    pub(super) fn reserve(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        peer: &str,
        expected: &SessionHistoryCursor,
        admission: RunAdmission,
    ) -> TalosResult<Reservation> {
        if uuid::Uuid::parse_str(peer).is_err() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Coordinator identity is invalid",
            ));
        }
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved || state.reservations.contains_key(&context.session_id) {
            return Err(busy());
        }
        let previous_marker = self.load(&state, &context.session_id)?;
        if let Some(marker) = &previous_marker {
            binding(marker, context)?;
            if &marker.history_cursor != expected {
                return Err(conflict());
            }
            if !marker.cleanup_confirmed {
                return Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Worker Session cleanup requires recovery by its last coordinator",
                ));
            }
            if marker.active.is_some()
                && !(matches!(admission, RunAdmission::Continuation)
                    && marker.active.as_ref() == Some(identity)
                    && marker.coordinator_id == peer)
            {
                return Err(busy());
            }
        }
        let mut marker = previous_marker.clone().unwrap_or_else(|| Marker {
            binding: Binding::from(context),
            history_cursor: expected.clone(),
            coordinator_id: peer.into(),
            active: None,
            cleanup_confirmed: true,
        });
        marker.coordinator_id = peer.into();
        marker.active = Some(identity.clone());
        self.save(&context.session_id, &marker)?;
        state
            .reservations
            .insert(context.session_id.clone(), marker);
        Ok(Reservation {
            gate: self.clone(),
            execution: None,
            session_id: Some(context.session_id.clone()),
            consumed: false,
            previous_marker,
        })
    }
    fn consuming(
        &self,
        identity: &AgentTurnRef,
        binding: Option<&Arc<super::BoundSession>>,
    ) -> TalosResult<()> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if let Some(binding) = binding {
            Self::check_binding(&state, binding)?;
        }
        let cached = state
            .reservations
            .get_mut(&identity.session_id)
            .ok_or_else(conflict)?;
        let mut marker = cached.clone();
        marker.active = Some(identity.clone());
        marker.cleanup_confirmed = false;
        self.save(&identity.session_id, &marker)?;
        *cached = marker;
        Ok(())
    }
    pub(super) fn cleaned(&self, identity: &AgentTurnRef) -> TalosResult<()> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        let mut marker = self
            .load(&state, &identity.session_id)?
            .ok_or_else(conflict)?;
        if marker.active.as_ref() != Some(identity) {
            return Err(conflict());
        }
        marker.cleanup_confirmed = true;
        self.save(&identity.session_id, &marker)?;
        if let Some(cached) = state.reservations.get_mut(&identity.session_id) {
            *cached = marker;
        }
        Ok(())
    }
    /// Advance the causal marker from the Worker's own committed terminal facts.
    pub(super) fn settled(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        history_cursor: SessionHistoryCursor,
    ) -> TalosResult<()> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        let mut marker = self
            .load(&state, &context.session_id)?
            .ok_or_else(conflict)?;
        binding(&marker, context)?;
        if marker
            .active
            .as_ref()
            .is_some_and(|active| active != identity)
            || history_cursor.completed_turn_id.as_deref() != Some(identity.turn_id.as_str())
            || history_cursor.history_generation != marker.history_cursor.history_generation
            || history_cursor.completed_event_sequence == 0
        {
            return Err(conflict());
        }
        marker.active = None;
        marker.cleanup_confirmed = true;
        marker.history_cursor = history_cursor;
        self.save(&context.session_id, &marker)?;
        if let Some(cached) = state.reservations.get_mut(&context.session_id) {
            *cached = marker;
        }
        Ok(())
    }

    /// Release only a pre-admission marker proven absent from the local journal.
    pub(super) fn reconcile_unadmitted(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        history_cursor: SessionHistoryCursor,
    ) -> TalosResult<()> {
        let state = self.state.lock().expect("Worker Session gate lock");
        if state.reservations.contains_key(&context.session_id) {
            return Ok(());
        }
        let Some(mut marker) = self.load(&state, &context.session_id)? else {
            return Ok(());
        };
        binding(&marker, context)?;
        if marker.active.as_ref() != Some(identity) || marker.history_cursor != history_cursor {
            return Ok(());
        }
        marker.active = None;
        marker.cleanup_confirmed = true;
        self.save(&context.session_id, &marker)
    }

    /// The caller holds the cross-process lease. A second operation on this
    /// runtime can still race the journal read: only update the observed marker.
    pub(super) fn reconcile_idle_journal(
        &self,
        context: &AgentSessionContext,
        observed: &SessionExecutionState,
        cursor: &SessionHistoryCursor,
        owner: &talos_run_control::SessionOwner,
    ) -> TalosResult<()> {
        let state = self.state.lock().expect("Worker Session gate lock");
        if state.reservations.contains_key(&context.session_id) {
            return Ok(());
        }
        let Some(mut marker) = self.load(&state, &context.session_id)? else {
            return Ok(());
        };
        binding(&marker, context)?;
        if marker.active != observed.active_turn
            || marker.history_cursor != observed.history_cursor
            || Some(marker.coordinator_id.as_str()) != observed.coordinator_id.as_deref()
        {
            return Ok(());
        }
        if let Some(identity) = &marker.active {
            // A terminal journal event alone cannot confirm local Provider cleanup.
            if !marker.cleanup_confirmed && owner.holds_turn(identity) {
                return Ok(());
            }
            if cursor.completed_turn_id.as_deref() == Some(&identity.turn_id) {
                if cursor.history_generation != marker.history_cursor.history_generation
                    || cursor.completed_event_sequence == 0
                {
                    return Err(conflict());
                }
            } else if *cursor != marker.history_cursor || owner.holds_turn(identity) {
                return Ok(());
            }
        } else if !marker.cleanup_confirmed || marker.history_cursor == *cursor {
            return Ok(());
        }
        let previous = marker.active.take();
        marker.cleanup_confirmed = true;
        marker.history_cursor = cursor.clone();
        self.save(&context.session_id, &marker)?;
        if let Some(identity) = previous {
            owner.release_turn(&identity);
        }
        Ok(())
    }

    pub(super) fn reset_cursor(
        &self,
        context: &AgentSessionContext,
        history_cursor: SessionHistoryCursor,
    ) -> TalosResult<()> {
        let mut state = self.state.lock().expect("Worker Session gate lock");
        let mut marker = self
            .load(&state, &context.session_id)?
            .ok_or_else(conflict)?;
        binding(&marker, context)?;
        if marker.active.is_some()
            || !marker.cleanup_confirmed
            || (history_cursor.history_generation != marker.history_cursor.history_generation
                && history_cursor.history_generation
                    != marker.history_cursor.history_generation + 1)
            || history_cursor.completed_turn_id.is_some()
            || history_cursor.completed_event_sequence != 0
        {
            return Err(conflict());
        }
        marker.history_cursor = history_cursor;
        self.save(&context.session_id, &marker)?;
        if let Some(cached) = state.reservations.get_mut(&context.session_id) {
            *cached = marker;
        }
        Ok(())
    }

    pub(super) fn maintenance(
        &self,
        context: &AgentSessionContext,
        peer: &str,
        expected_history_cursor: &SessionHistoryCursor,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(
            context,
            peer,
            Maintenance::Idle(expected_history_cursor.clone()),
        )
    }
    pub(super) fn binding_update(
        &self,
        context: &AgentSessionContext,
        peer: &str,
        expected: SessionHistoryCursor,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(context, peer, Maintenance::Binding(expected))
    }

    pub(super) fn fork_target(
        &self,
        context: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(context, peer, Maintenance::ForkTarget)
    }
    pub(super) fn reflection(
        &self,
        context: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(context, peer, Maintenance::Reflection)
    }
    fn reserve_maintenance(
        &self,
        context: &AgentSessionContext,
        peer: &str,
        operation: Maintenance,
    ) -> TalosResult<Reservation> {
        if uuid::Uuid::parse_str(peer).is_err() {
            return Err(conflict());
        }
        let mut state = self.state.lock().expect("Worker Session gate lock");
        if state.configuration_reserved || state.reservations.contains_key(&context.session_id) {
            return Err(busy());
        }
        let mut marker = self
            .load(&state, &context.session_id)?
            .unwrap_or_else(|| Marker {
                binding: Binding::from(context),
                history_cursor: match &operation {
                    Maintenance::Idle(expected) | Maintenance::Binding(expected) => {
                        expected.clone()
                    }
                    Maintenance::Reflection | Maintenance::ForkTarget => Default::default(),
                },
                coordinator_id: peer.into(),
                active: None,
                cleanup_confirmed: true,
            });
        binding(&marker, context)?;
        if let Maintenance::Idle(expected) | Maintenance::Binding(expected) = &operation {
            if marker.history_cursor != *expected {
                return Err(conflict());
            }
        }
        if !marker.cleanup_confirmed
            || marker.active.is_some()
                && !(matches!(operation, Maintenance::Reflection) && marker.coordinator_id == peer)
        {
            return Err(busy());
        }
        if matches!(operation, Maintenance::Idle(_) | Maintenance::ForkTarget) {
            state.bindings.remove(&context.session_id);
        }
        // A rejected fork must not create a durable binding for a fresh target.
        if !matches!(operation, Maintenance::ForkTarget) {
            marker.coordinator_id = peer.into();
            self.save(&context.session_id, &marker)?;
        }
        state
            .reservations
            .insert(context.session_id.clone(), marker);
        Ok(Reservation {
            gate: self.clone(),
            execution: None,
            session_id: Some(context.session_id.clone()),
            consumed: true,
            previous_marker: None,
        })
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
        "Session execution boundary does not match the bound Worker",
    )
}
fn busy() -> TalosError {
    TalosError::new(
        ErrorCode::ActiveTurnRunning,
        "Session is reserved or active on this Worker",
    )
}
fn io_error(error: std::io::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ServiceUnavailable,
        "Worker execution marker could not be persisted",
        error,
    )
}

#[cfg(test)]
#[path = "session_gate_tests.rs"]
mod tests;

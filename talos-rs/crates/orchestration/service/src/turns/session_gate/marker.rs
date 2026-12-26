use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use talos_run_control::SessionOwner;

#[path = "cleanup.rs"]
mod cleanup;

impl SessionGate {
    fn load_required(&self, state: &State, session_id: &str) -> TalosResult<Marker> {
        self.load(state, session_id)?.ok_or_else(conflict)
    }

    fn save_and_sync(&self, state: &mut State, id: &str, marker: Marker) -> TalosResult<()> {
        self.save(id, &marker)?;
        if let Some(cached) = state.reservations.get_mut(id) {
            cached.marker = marker;
        }
        Ok(())
    }

    fn decode_marker(bytes: &[u8]) -> TalosResult<Marker> {
        serde_json::from_slice(bytes).map_err(|error| {
            TalosError::internal_with_source(
                "Execution marker is invalid; recovery is required.",
                error,
            )
        })
    }

    pub(super) fn visit_markers(
        &self,
        mut visit: impl FnMut(Marker) -> TalosResult<()>,
    ) -> TalosResult<()> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(error)),
        };
        for entry in entries {
            let path = entry.map_err(io_error)?.path();
            if path.extension() == Some(std::ffi::OsStr::new("json")) {
                let mut marker = Self::decode_marker(&std::fs::read(&path).map_err(io_error)?)?;
                if let Some(receipt) = marker.pending.as_ref().and_then(|p| p.completion.as_ref()) {
                    let id = receipt.session_id.clone();
                    if self.path(&id).as_ref() == Some(&path) {
                        marker.reconcile_completion(&id);
                    }
                }
                visit(marker)?;
            }
        }
        Ok(())
    }

    pub(crate) fn active_sessions(&self) -> TalosResult<Vec<AgentSessionContext>> {
        let _state = self.lock_state();
        let mut sessions = Vec::new();
        self.visit_markers(|marker| {
            if let Some(turn) = marker.active {
                sessions.push(AgentSessionContext::from_saved_ids(
                    marker.binding.provider_kind,
                    marker.binding.bound_agent_id,
                    turn.session_id,
                    marker.binding.workspace_id,
                    marker.binding.user_id,
                ));
            }
            Ok(())
        })?;
        Ok(sessions)
    }

    pub(crate) fn is_local_turn(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        identity: &AgentTurnRef,
    ) -> bool {
        let state = self.lock_state();
        state
            .reservations
            .get(&identity.session_id)
            .is_some_and(|active| {
                active.consuming
                    && active.marker.active.as_ref() == Some(identity)
                    && active.marker.binding.provider_kind == provider_kind
                    && active.marker.binding.bound_agent_id.as_deref() == bound_agent_id
            })
    }

    pub(crate) fn authorize_active(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        identity: &AgentTurnRef,
        peer: &str,
    ) -> TalosResult<bool> {
        let state = self.lock_state();
        let marker = self.load(&state, &identity.session_id)?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Agent Turn is not known to this node instance",
            )
        })?;
        if marker.binding.provider_kind != provider_kind
            || marker.binding.bound_agent_id.as_deref() != bound_agent_id
            || marker.active.as_ref() != Some(identity)
            || marker.coordinator_id != peer
        {
            return Err(conflict());
        }
        Ok(marker.cleanup_confirmed && !state.reservations.contains_key(&identity.session_id))
    }

    /// The caller has the OS Session lock. Reserve the exact stale marker so
    /// another operation in this process cannot admit or resume it during repair.
    pub(crate) fn reserve_orphan(
        &self,
        context: &AgentSessionContext,
        observed: &SessionExecutionState,
        identity: &AgentTurnRef,
        owner: &SessionOwner,
    ) -> TalosResult<Option<Reservation>> {
        let mut state = self.lock_state();
        if state.configuration_reserved
            || state.is_locally_reserved(&context.session_id)
            || owner.holds_turn(identity)
        {
            return Ok(None);
        }
        let Some(marker) = self.load(&state, &context.session_id)? else {
            return Ok(None);
        };
        binding(&marker, context)?;
        if marker.pending.is_some()
            || marker.active.as_ref() != Some(identity)
            || observed.coordinator_id.as_deref() != Some(&marker.coordinator_id)
            || observed.history_cursor != marker.history_cursor
        {
            return Ok(None);
        }
        let token = self.allocate_token();
        state.reservations.insert(
            context.session_id.clone(),
            ActiveReservation {
                marker,
                token,
                consuming: false,
            },
        );
        Ok(Some(self.reservation(
            Some(context.session_id.clone()),
            token,
            true,
            None,
        )))
    }

    pub(crate) fn mark_maintenance_cleanup_unconfirmed(&self, session_id: &str) -> TalosResult<()> {
        let mut state = self.lock_state();
        if let Some(mut marker) = self.load(&state, session_id)? {
            marker.cleanup_confirmed = false;
            self.save_and_sync(&mut state, session_id, marker)?;
        }
        Ok(())
    }

    /// Reserve the SessionGate while cancelling a non-local WaitingForInput Turn.
    pub(crate) fn reserve_cancel_waiting(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        identity: &AgentTurnRef,
        peer: &str,
        can_confirm: impl FnOnce() -> bool,
    ) -> TalosResult<Reservation> {
        let mut state = self.lock_state();
        let mut marker = self
            .load(&state, &identity.session_id)?
            .ok_or_else(cleanup_unconfirmed)?;
        if marker.binding.provider_kind != provider_kind
            || marker.binding.bound_agent_id.as_deref() != bound_agent_id
            || marker.active.as_ref() != Some(identity)
            || marker.coordinator_id != peer
        {
            return Err(conflict());
        }
        if state.configuration_reserved || state.is_locally_reserved(&identity.session_id) {
            return Err(busy());
        }
        if !marker.cleanup_confirmed {
            if marker.pending.is_some() || !can_confirm() {
                return Err(cleanup_unconfirmed());
            }
            marker.cleanup_confirmed = true;
            self.save(&identity.session_id, &marker)?;
        }
        let token = self.allocate_token();
        state.reservations.insert(
            identity.session_id.clone(),
            ActiveReservation {
                marker,
                token,
                consuming: false,
            },
        );
        Ok(self.reservation(Some(identity.session_id.clone()), token, true, None))
    }

    /// The caller holds the execution session lease. Reconcile only the marker
    /// authorized for this coordinator and exact Turn.
    pub(crate) fn confirm_orphan_cleanup(
        &self,
        provider_kind: AgentProviderKind,
        bound_agent_id: Option<&str>,
        identity: &AgentTurnRef,
        peer: &str,
        can_confirm: impl FnOnce() -> bool,
    ) -> TalosResult<()> {
        let state = self.lock_state();
        if state.reservations.contains_key(&identity.session_id) {
            return Err(cleanup_unconfirmed());
        }
        let mut marker = self
            .load(&state, &identity.session_id)?
            .ok_or_else(cleanup_unconfirmed)?;
        if marker.binding.provider_kind != provider_kind
            || marker.binding.bound_agent_id.as_deref() != bound_agent_id
            || marker.active.as_ref() != Some(identity)
            || marker.coordinator_id != peer
        {
            return Err(conflict());
        }
        if !marker.cleanup_confirmed {
            if marker.pending.is_some() || !can_confirm() {
                return Err(cleanup_unconfirmed());
            }
            marker.cleanup_confirmed = true;
            self.save(&identity.session_id, &marker)?;
        }
        Ok(())
    }

    pub(super) fn load(&self, state: &State, session_id: &str) -> TalosResult<Option<Marker>> {
        if session_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session identity is invalid",
            ));
        }
        if let Some(active) = state.reservations.get(session_id) {
            return Ok(Some(active.marker.clone()));
        }
        let Some(path) = self.path(session_id) else {
            return Ok(None);
        };
        // Without a local reservation, another owner may have advanced the marker.
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut marker = Self::decode_marker(&bytes)?;
                marker.reconcile_completion(session_id);
                Ok(Some(marker))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(error)),
        }
    }

    fn path(&self, id: &str) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|root| root.join(format!("{:x}.json", Sha256::digest(id.as_bytes()))))
    }

    pub(super) fn save(&self, id: &str, marker: &Marker) -> TalosResult<()> {
        let Some(path) = self.path(id) else {
            return Ok(());
        };
        talos_fs::write_json_pretty_with(
            &path,
            marker,
            talos_fs::WriteOptions {
                permissions: Some(talos_fs::FilePermissions::unix(0o600)),
                ..Default::default()
            },
        )
    }

    pub(super) fn remove_marker(&self, id: &str) -> TalosResult<()> {
        let (Some(root), Some(path)) = (&self.root, self.path(id)) else {
            return Ok(());
        };
        talos_fs::remove_file(&path)?;
        fs::File::open(root)
            .and_then(|dir| dir.sync_all())
            .map_err(io_error)
    }

    pub(crate) fn read(&self, context: &AgentSessionContext) -> TalosResult<SessionExecutionState> {
        let state = self.lock_state();
        let Some(marker) = self.load(&state, &context.session_id)? else {
            return Ok(SessionExecutionState {
                history_cursor: SessionHistoryCursor::default(),
                active_turn: None,
                coordinator_id: None,
                handoff_ready: !state.is_locally_reserved(&context.session_id),
            });
        };
        binding(&marker, context)?;
        let handoff_ready = marker.active.is_none()
            && marker.cleanup_confirmed
            && !state.is_locally_reserved(&context.session_id);
        Ok(SessionExecutionState {
            history_cursor: marker.history_cursor,
            active_turn: marker.active,
            coordinator_id: Some(marker.coordinator_id),
            handoff_ready,
        })
    }

    /// Called with the trusted configuration from Start or a Session operation.
    /// A Session can own queued work before its first journal event.
    pub(crate) fn check_owner(
        &self,
        session: &AgentSessionContext,
        owner: Option<&str>,
    ) -> TalosResult<()> {
        // An idle or restarted runtime may have no live binding. Claimed local
        // Sessions retain their original filesystem namespace.
        let user = session.workspace.user_id.as_str();
        if owner.is_some_and(|account| {
            account != user && !matches!(user, "anonymous" | talos_types::LOCAL_COMPUTER_ID)
        }) {
            return Err(TalosError::authorization_denied());
        }
        let state = self.lock_state();
        if let Some(marker) = self.load(&state, &session.session_id)? {
            binding(&marker, session)?;
        }
        if let Some(binding) = state.live_binding(&session.session_id) {
            if binding.owner.as_deref() != owner
                || Binding::from(&binding.context.session) != Binding::from(session)
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(())
    }

    pub(crate) fn reserve(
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
                "Session gate owner identity is invalid",
            ));
        }
        let mut state = self.lock_state();
        if state.configuration_reserved || state.reservations.contains_key(&context.session_id) {
            return Err(busy());
        }
        if let Some(ingress) = state.ingress.get_mut(&context.session_id) {
            let matched = matches!(
                &ingress.kind,
                IngressKind::Turn {
                    identity: lock_id,
                    admission: lock_admission,
                } if lock_id == identity && *lock_admission == admission
            ) && current_turn_token() == Some(ingress.token);
            if !matched {
                return Err(busy());
            }
            ingress.handed_off = true;
        }
        let previous_marker = self.load(&state, &context.session_id)?;
        if let Some(marker) = &previous_marker {
            binding(marker, context)?;
            if &marker.history_cursor != expected {
                return Err(conflict());
            }
            if !marker.cleanup_confirmed {
                return Err(cleanup_unconfirmed());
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
            pending: None,
        });
        marker.coordinator_id = peer.into();
        marker.active = Some(identity.clone());
        self.save(&context.session_id, &marker)?;
        let token = self.allocate_token();
        state.reservations.insert(
            context.session_id.clone(),
            ActiveReservation {
                marker,
                token,
                consuming: false,
            },
        );
        Ok(self.reservation(
            Some(context.session_id.clone()),
            token,
            false,
            previous_marker,
        ))
    }

    pub(super) fn consuming(
        &self,
        identity: &AgentTurnRef,
        token: u64,
        binding: Option<&Arc<BoundSession>>,
    ) -> TalosResult<()> {
        let mut state = self.lock_state();
        if let Some(binding) = binding {
            Self::check_binding(&state, binding)?;
        }
        let cached = state
            .reservations
            .get_mut(&identity.session_id)
            .filter(|active| active.token == token)
            .ok_or_else(conflict)?;
        let mut marker = cached.marker.clone();
        marker.active = Some(identity.clone());
        marker.cleanup_confirmed = false;
        self.save(&identity.session_id, &marker)?;
        cached.marker = marker;
        cached.consuming = true;
        Ok(())
    }

    pub(crate) fn cleaned(&self, identity: &AgentTurnRef) -> TalosResult<()> {
        let mut state = self.lock_state();
        let mut marker = self.load_required(&state, &identity.session_id)?;
        if marker.pending.is_some() || marker.active.as_ref() != Some(identity) {
            return Err(conflict());
        }
        marker.cleanup_confirmed = true;
        self.save_and_sync(&mut state, &identity.session_id, marker)
    }

    /// Advance the causal marker from the runtime's own committed terminal facts.
    pub(crate) fn settled(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        history_cursor: SessionHistoryCursor,
    ) -> TalosResult<()> {
        let mut state = self.lock_state();
        let mut marker = self.load_required(&state, &context.session_id)?;
        binding(&marker, context)?;
        if marker.pending.is_some()
            || (marker.active.is_none() && !marker.cleanup_confirmed)
            || marker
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
        self.save_and_sync(&mut state, &context.session_id, marker)
    }

    /// Release only a pre-admission marker proven absent from the local journal.
    pub(crate) fn reconcile_unadmitted(
        &self,
        context: &AgentSessionContext,
        identity: &AgentTurnRef,
        history_cursor: SessionHistoryCursor,
    ) -> TalosResult<()> {
        let state = self.lock_state();
        if state.reservations.contains_key(&context.session_id) {
            return Ok(());
        }
        let Some(mut marker) = self.load(&state, &context.session_id)? else {
            return Ok(());
        };
        binding(&marker, context)?;
        if marker.pending.is_some()
            || marker.active.as_ref() != Some(identity)
            || marker.history_cursor != history_cursor
        {
            return Ok(());
        }
        marker.active = None;
        marker.cleanup_confirmed = true;
        self.save(&context.session_id, &marker)
    }

    /// The caller holds the cross-process lease. A second operation on this
    /// runtime can still race the journal read: only update the observed marker.
    pub(crate) fn reconcile_idle_journal(
        &self,
        context: &AgentSessionContext,
        observed: &SessionExecutionState,
        cursor: &SessionHistoryCursor,
        owner: &SessionOwner,
    ) -> TalosResult<()> {
        let state = self.lock_state();
        if state.reservations.contains_key(&context.session_id) {
            return Ok(());
        }
        let Some(mut marker) = self.load(&state, &context.session_id)? else {
            return Ok(());
        };
        binding(&marker, context)?;
        if marker.pending.is_some()
            || marker.active != observed.active_turn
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

    pub(crate) fn maintenance(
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

    pub(crate) fn binding_update(
        &self,
        context: &AgentSessionContext,
        peer: &str,
        expected: SessionHistoryCursor,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(context, peer, Maintenance::Binding(expected))
    }

    pub(crate) fn fork_target(
        &self,
        context: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<Reservation> {
        self.reserve_maintenance(context, peer, Maintenance::ForkTarget)
    }

    pub(crate) fn fork_sessions(
        &self,
        source: Option<&AgentSessionContext>,
        target: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<(Option<Reservation>, Reservation)> {
        let Some(source) = source else {
            return self
                .fork_target(target, peer)
                .map(|reservation| (None, reservation));
        };
        if uuid::Uuid::parse_str(peer).is_err() {
            return Err(conflict());
        }
        if source.session_id == target.session_id {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork requires distinct source and target Sessions.",
            ));
        }
        let mut state = self.lock_state();
        if state.configuration_reserved {
            return Err(busy());
        }
        let ordered = if source.session_id < target.session_id {
            [
                (source, Maintenance::ForkSource),
                (target, Maintenance::ForkTarget),
            ]
        } else {
            [
                (target, Maintenance::ForkTarget),
                (source, Maintenance::ForkSource),
            ]
        };
        let mut prepared = Vec::with_capacity(2);
        for (context, operation) in ordered {
            if state.reservations.contains_key(&context.session_id) {
                return Err(busy());
            }
            if let Some(ingress) = state.ingress.get(&context.session_id) {
                let matched = matches!(ingress.kind, IngressKind::Maintenance)
                    && current_maintenance_token() == Some(ingress.token);
                if !matched {
                    return Err(busy());
                }
            }
            let marker = self
                .load(&state, &context.session_id)?
                .unwrap_or_else(|| Marker {
                    binding: Binding::from(context),
                    history_cursor: Default::default(),
                    coordinator_id: peer.into(),
                    active: None,
                    cleanup_confirmed: true,
                    pending: None,
                });
            binding(&marker, context)?;
            if !marker.cleanup_confirmed {
                if marker.active.is_some() {
                    return Err(busy());
                }
                return Err(cleanup_unconfirmed());
            }
            if marker.active.is_some() {
                return Err(busy());
            }
            prepared.push((context, operation, marker));
        }
        state.bindings.remove(&target.session_id);
        let mut source_reservation = None;
        let mut target_reservation = None;
        for (context, operation, marker) in prepared {
            let token = self.allocate_token();
            state.reservations.insert(
                context.session_id.clone(),
                ActiveReservation {
                    marker,
                    token,
                    consuming: false,
                },
            );
            let reservation = self.reservation(Some(context.session_id.clone()), token, true, None);
            match operation {
                Maintenance::ForkSource => source_reservation = Some(reservation),
                Maintenance::ForkTarget => target_reservation = Some(reservation),
                _ => unreachable!(),
            }
        }
        Ok((
            source_reservation,
            target_reservation.expect("fork target reservation"),
        ))
    }

    pub(crate) fn reflection(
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
        let mut state = self.lock_state();
        if state.configuration_reserved || state.reservations.contains_key(&context.session_id) {
            return Err(busy());
        }
        let retry = match state.ingress.get(&context.session_id) {
            Some(ingress) if current_maintenance_token() == Some(ingress.token) => {
                match &ingress.kind {
                    IngressKind::Maintenance => None,
                    IngressKind::Retry(pending) if matches!(operation, Maintenance::Idle(_)) => {
                        Some(pending)
                    }
                    _ => return Err(busy()),
                }
            }
            Some(_) => return Err(busy()),
            None => None,
        };
        let mut marker = self
            .load(&state, &context.session_id)?
            .unwrap_or_else(|| Marker {
                binding: Binding::from(context),
                history_cursor: match &operation {
                    Maintenance::Idle(expected) | Maintenance::Binding(expected) => {
                        expected.clone()
                    }
                    Maintenance::Reflection | Maintenance::ForkSource | Maintenance::ForkTarget => {
                        Default::default()
                    }
                },
                coordinator_id: peer.into(),
                active: None,
                cleanup_confirmed: true,
                pending: None,
            });
        binding(&marker, context)?;
        if retry != marker.pending.as_ref() {
            return Err(cleanup_unconfirmed());
        }
        if let Maintenance::Idle(expected) | Maintenance::Binding(expected) = &operation {
            if marker.history_cursor != *expected
                && !(retry.is_some()
                    && expected.is_cleared_successor_of(marker.history_cursor.history_generation))
            {
                return Err(conflict());
            }
        }
        if !marker.cleanup_confirmed && retry.is_none() {
            if marker.active.is_some() && !matches!(operation, Maintenance::Reflection) {
                return Err(busy());
            }
            return Err(cleanup_unconfirmed());
        }
        if marker.active.is_some()
            && !(matches!(operation, Maintenance::Reflection) && marker.coordinator_id == peer)
        {
            return Err(busy());
        }
        if matches!(operation, Maintenance::Idle(_) | Maintenance::ForkTarget) {
            state.bindings.remove(&context.session_id);
        }
        // A rejected fork must not create a durable binding for a fresh target.
        if !matches!(operation, Maintenance::ForkSource | Maintenance::ForkTarget) {
            marker.coordinator_id = peer.into();
            self.save(&context.session_id, &marker)?;
        }
        let token = self.allocate_token();
        state.reservations.insert(
            context.session_id.clone(),
            ActiveReservation {
                marker,
                token,
                consuming: false,
            },
        );
        Ok(self.reservation(Some(context.session_id.clone()), token, true, None))
    }
}

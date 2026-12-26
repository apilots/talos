//! Fence cleanup retries to the original reservation and cursor.
use super::*;
use std::sync::atomic::AtomicBool;

tokio::task_local! {
    static CLEANUP_CALL: Arc<CleanupOwner>;
    static STORE_REPLAY: CleanupReceipt;
}

/// Issued only to the original invocation. A detached Dream worker can
/// settle before its receiver wakes, but cannot attest after losing its slot.
pub(in crate::turns) struct CleanupOwner {
    gate: SessionGate,
    token: u64,
    receipt: CleanupReceipt,
    cleared: AtomicBool,
}

pub(in crate::turns) fn cleanup_owner(
    session: &AgentSessionContext,
) -> TalosResult<Option<Arc<CleanupOwner>>> {
    let Ok(owner) = CLEANUP_CALL.try_with(Arc::clone) else {
        return Ok(None);
    };
    if owner.receipt.session_id != session.session_id
        || owner.receipt.binding != Binding::from(session)
    {
        return Err(cleanup_unconfirmed());
    }
    Ok(Some(owner))
}

impl CleanupOwner {
    pub(in crate::turns) fn operation_id(&self) -> &str {
        &self.receipt.id
    }

    pub(in crate::turns) fn complete(&self, phase: CleanupOperation) -> TalosResult<()> {
        use CleanupOperation::{Dream, Session};
        use SessionMaintenance::{Clear, Close, Retire};
        let receipt = &self.receipt;
        let mut state = self.gate.lock_state();
        let active = state
            .reservations
            .get_mut(&receipt.session_id)
            .filter(|active| {
                active.token == self.token && receipt.matches(&active.marker, &receipt.session_id)
            })
            .ok_or_else(cleanup_unconfirmed)?;
        let mut marker = active.marker.clone();
        let pending = marker.pending.as_mut().ok_or_else(cleanup_unconfirmed)?;
        if pending.completion.is_some() {
            return Err(cleanup_unconfirmed());
        }
        match (pending.operation, phase) {
            (Session(Retire), Session(Clear)) if !self.cleared.swap(true, Ordering::AcqRel) => {
                return Ok(())
            }
            (Session(Retire), Session(Close)) if self.cleared.load(Ordering::Acquire) => (),
            (Session(Clear), Session(Clear))
            | (Session(Close), Session(Close))
            | (Dream, Dream) => (),
            _ => return Err(cleanup_unconfirmed()),
        }
        pending.completion = Some(Box::new(receipt.clone()));
        self.gate
            .save(&receipt.session_id, &marker)
            .map_err(|error| {
                TalosError::from_source(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Cannot persist Provider cleanup confirmation.",
                    error,
                )
            })?;
        active.marker = marker;
        Ok(())
    }
}

pub(in crate::turns) fn replaying_cleanup(
    session: &AgentSessionContext,
    operation: SessionMaintenance,
    cursor: &SessionHistoryCursor,
) -> TalosResult<bool> {
    STORE_REPLAY
        .try_with(|receipt| {
            if receipt.session_id != session.session_id
                || receipt.binding != Binding::from(session)
                || receipt.operation != CleanupOperation::Session(operation)
                || &receipt.cursor != cursor
            {
                return Err(cleanup_unconfirmed());
            }
            Ok(true)
        })
        .unwrap_or(Ok(false))
}

impl CleanupRetry<'_> {
    pub(crate) fn provider_completed(&self) -> bool {
        self.pending.completion.is_some()
    }

    pub(crate) async fn resume_store(
        &self,
        call: impl std::future::Future<Output = TalosResult<()>>,
    ) -> TalosResult<()> {
        let marker = self
            .reservation
            .current_marker(&self.reservation.gate.lock_state())?;
        if marker.pending.as_ref() != Some(&self.pending) || marker.history_cursor != self.cursor {
            return Err(cleanup_unconfirmed());
        }
        let receipt = self
            .pending
            .completion
            .as_deref()
            .ok_or_else(cleanup_unconfirmed)?;
        STORE_REPLAY.scope(receipt.clone(), call).await
    }
}

pub(crate) struct CleanupRetry<'a> {
    reservation: &'a Reservation,
    _lease: &'a talos_run_control::SessionLease,
    pending: PendingCleanup,
    pub(crate) cursor: SessionHistoryCursor,
}

impl Reservation {
    fn current_marker(&self, state: &State) -> TalosResult<Marker> {
        let id = self.session_id.as_ref().ok_or_else(conflict)?;
        state
            .reservations
            .get(id)
            .filter(|active| active.token == self.token)
            .map(|active| active.marker.clone())
            .ok_or_else(conflict)
    }

    pub(crate) fn cleanup_retry<'a>(
        &'a self,
        operation: SessionMaintenance,
        lease: Option<&'a talos_run_control::SessionLease>,
    ) -> TalosResult<Option<CleanupRetry<'a>>> {
        let marker = self.current_marker(&self.gate.lock_state())?;
        if marker.pending.is_none() {
            return Ok(None);
        }
        let lease = lease.ok_or_else(cleanup_unconfirmed)?;
        marker.validate_retry(self.session_id.as_deref().ok_or_else(conflict)?, operation)?;
        let pending = marker.pending.ok_or_else(cleanup_unconfirmed)?;
        Ok(Some(CleanupRetry {
            reservation: self,
            _lease: lease,
            pending,
            cursor: marker.history_cursor,
        }))
    }

    fn begin_cleanup(&self, operation: CleanupOperation) -> TalosResult<(Marker, CleanupReceipt)> {
        let mut state = self.gate.lock_state();
        let original = self.current_marker(&state)?;
        let session_id = self.session_id.clone().ok_or_else(conflict)?;
        if original.pending.as_ref().is_some_and(|pending| {
            pending.operation != operation
                || pending.completion.is_some()
                || original.binding.provider_kind != AgentProviderKind::Kernel
        }) {
            return Err(cleanup_unconfirmed());
        }
        let receipt = CleanupReceipt {
            id: format!("session_operation_{}", uuid::Uuid::new_v4().simple()),
            session_id,
            operation,
            binding: original.binding.clone(),
            cursor: original.history_cursor.clone(),
            active: original.active.clone(),
        };
        let mut marker = original.clone();
        marker.cleanup_confirmed = false;
        marker.pending = Some(PendingCleanup {
            id: receipt.id.clone(),
            operation,
            completion: None,
        });
        self.gate
            .save_and_sync(&mut state, &receipt.session_id, marker)?;
        Ok((original, receipt))
    }

    #[cfg(test)]
    pub(crate) fn record_cleanup_failure(&self, operation: SessionMaintenance) -> TalosResult<()> {
        self.begin_cleanup(CleanupOperation::Session(operation))
            .map(|_| ())
    }

    /// Persist the fence before the Harness can dispatch. A dropped future leaves it intact.
    pub(crate) async fn track_cleanup<T>(
        &self,
        operation: CleanupOperation,
        future: impl std::future::Future<Output = TalosResult<T>>,
    ) -> TalosResult<T> {
        let (original, receipt) = self.begin_cleanup(operation)?;
        let owner = Arc::new(CleanupOwner {
            gate: self.gate.clone(),
            token: self.token,
            receipt,
            cleared: AtomicBool::new(false),
        });
        let result = CLEANUP_CALL.scope(owner.clone(), future).await;
        let receipt = &owner.receipt;
        if result
            .as_ref()
            .is_err_and(|error| error.is_code(ErrorCode::RunCleanupUnconfirmed))
        {
            return result;
        }
        let mut state = self.gate.lock_state();
        let active = state
            .reservations
            .get_mut(&receipt.session_id)
            .filter(|active| {
                active.token == self.token && receipt.matches(&active.marker, &receipt.session_id)
            })
            .ok_or_else(conflict)?;
        if active.marker.has_completion(&receipt.session_id) {
            if result.is_ok() {
                // Keep the proof on disk through the journal cursor update.
                active.marker = original;
            } else if receipt.binding.provider_kind == AgentProviderKind::Kernel {
                // A returned Store error after confirmed Kernel cleanup permits
                // another maintenance operation. Native cleanup is not repeatable.
                self.gate
                    .save_and_sync(&mut state, &receipt.session_id, original)?;
            }
        } else if owner.cleared.load(Ordering::Acquire) {
            // Retire stopped between Clear and Close.
            return Err(cleanup_unconfirmed());
        } else {
            // Ordinary rejections and a cold close cannot confirm any earlier operation.
            self.gate
                .save_and_sync(&mut state, &receipt.session_id, original)?;
        }
        result
    }
}

impl CleanupReceipt {
    fn matches(&self, marker: &Marker, session_id: &str) -> bool {
        self.session_id == session_id
            && !self.id.trim().is_empty()
            && !marker.cleanup_confirmed
            && self.binding == marker.binding
            && self.cursor == marker.history_cursor
            && self.active == marker.active
            && marker
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == self.id && pending.operation == self.operation)
    }
}

impl Marker {
    fn has_completion(&self, session_id: &str) -> bool {
        self.pending
            .as_ref()
            .and_then(|p| p.completion.as_ref())
            .is_some_and(|receipt| receipt.matches(self, session_id))
    }

    pub(in crate::turns::session_gate) fn validate_retry(
        &self,
        session_id: &str,
        operation: SessionMaintenance,
    ) -> TalosResult<()> {
        let pending = self.pending.as_ref().ok_or_else(cleanup_unconfirmed)?;
        if !matches!(
            operation,
            SessionMaintenance::Clear | SessionMaintenance::Retire
        ) || pending.id.trim().is_empty()
            || pending.operation != CleanupOperation::Session(operation)
            || (pending.completion.is_some() && !self.has_completion(session_id))
            || (pending.completion.is_none()
                && self.binding.provider_kind != AgentProviderKind::Kernel)
        {
            return Err(cleanup_unconfirmed());
        }
        Ok(())
    }

    /// Close and Dream have no destructive journal phase. Clear and Retire
    /// stay fenced until the matching journal operation is committed.
    pub(in crate::turns::session_gate) fn reconcile_completion(&mut self, session_id: &str) {
        if self.has_completion(session_id)
            && self.pending.as_ref().is_some_and(|p| {
                matches!(
                    p.operation,
                    CleanupOperation::Dream | CleanupOperation::Session(SessionMaintenance::Close)
                )
            })
        {
            self.cleanup_confirmed = true;
            self.pending = None;
        }
    }
}

impl SessionGate {
    pub(crate) fn reset_cursor(
        &self,
        context: &AgentSessionContext,
        history_cursor: SessionHistoryCursor,
        retry: Option<&CleanupRetry<'_>>,
    ) -> TalosResult<()> {
        let mut state = self.lock_state();
        let mut marker = self.load_required(&state, &context.session_id)?;
        binding(&marker, context)?;
        if let Some(retry) = retry {
            if state
                .reservations
                .get(&context.session_id)
                .is_none_or(|active| active.token != retry.reservation.token)
                || marker.pending.as_ref() != Some(&retry.pending)
                || marker.history_cursor != retry.cursor
            {
                return Err(conflict());
            }
            marker.pending = None;
            marker.cleanup_confirmed = true;
        }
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
        self.save_and_sync(&mut state, &context.session_id, marker)
    }
}

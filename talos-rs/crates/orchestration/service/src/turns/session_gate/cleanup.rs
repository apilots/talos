//! Fence cleanup retries to the original reservation and cursor.
use super::*;

pub(crate) struct CleanupRetry {
    token: u64,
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

    pub(crate) fn cleanup_retry(
        &self,
        operation: SessionMaintenance,
        lease: Option<&talos_run_control::SessionLease>,
    ) -> TalosResult<Option<CleanupRetry>> {
        let marker = self.current_marker(&self.gate.lock_state())?;
        let Some(pending) = marker.pending else {
            return Ok(None);
        };
        if lease.is_none()
            || pending.operation != CleanupOperation::Session(operation)
            || marker.binding.provider_kind != AgentProviderKind::Kernel
        {
            return Err(cleanup_unconfirmed());
        }
        Ok(Some(CleanupRetry {
            token: self.token,
            pending,
            cursor: marker.history_cursor,
        }))
    }

    fn begin_cleanup(&self, operation: CleanupOperation) -> TalosResult<(Marker, CleanupReceipt)> {
        let mut state = self.gate.lock_state();
        let original = self.current_marker(&state)?;
        let session_id = self.session_id.clone().ok_or_else(conflict)?;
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
        let (result, confirmed) = CleanupCall::run(&receipt, future).await;
        if result
            .as_ref()
            .is_err_and(|error| error.is_code(ErrorCode::RunCleanupUnconfirmed))
        {
            return result;
        }
        let mut state = self.gate.lock_state();
        let mut marker = self.current_marker(&state)?;
        if !receipt.matches(&marker, &receipt.session_id) {
            return Err(conflict());
        }
        if result.is_ok() && confirmed {
            // This receipt attests only to Provider cleanup. The Store journal and
            // product transaction remain authoritative for their own commits.
            marker.pending.as_mut().ok_or_else(conflict)?.completion =
                Some(Box::new(receipt.clone()));
            // The next marker write consumes the receipt. Keep the original local
            // retry token until reset_cursor verifies the committed journal cursor.
            self.gate.save(&receipt.session_id, &marker)?;
            state
                .reservations
                .get_mut(&receipt.session_id)
                .ok_or_else(conflict)?
                .marker = original;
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
    /// Project a durable success even if the originating process stopped before
    /// clearing the fence. Never advance history or commit a product mutation here.
    pub(in crate::turns::session_gate) fn reconcile_completion(&mut self, session_id: &str) {
        if self
            .pending
            .as_ref()
            .and_then(|p| p.completion.as_ref())
            .is_some_and(|receipt| receipt.matches(self, session_id))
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
        retry: Option<&CleanupRetry>,
    ) -> TalosResult<()> {
        let mut state = self.lock_state();
        let mut marker = self.load_required(&state, &context.session_id)?;
        binding(&marker, context)?;
        if let Some(retry) = retry {
            if state
                .reservations
                .get(&context.session_id)
                .is_none_or(|active| active.token != retry.token)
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

use super::TurnService;
use talos_error::{ErrorCode, TalosResult};
impl TurnService {
    pub(crate) async fn agent_exchange(
        &self,
        session: &str,
        request: &str,
    ) -> TalosResult<Vec<talos_types::AgentExchangeMessage>> {
        self.core
            .execution_store()?
            .agent_exchange(session, request)
            .await
    }

    pub(crate) async fn settle_detached_requests(&self) -> TalosResult<()> {
        let Some(store) = &self.core.execution_store else {
            return Ok(());
        };
        for target in store.close_detached_requests().await? {
            if let Some(binding) = self.sessions.load_binding(&target.session_id).await? {
                if let Err(error) =
                    Box::pin(self.interrupt_canonical_turn(&binding, &target.turn_id)).await
                {
                    if !error.is_code(ErrorCode::ResourceNotFound) {
                        talos_logging::report_error(&error);
                    }
                }
            }
        }
        Ok(())
    }

    /// A crash can leave an active marker before the first Store admission,
    /// with no delivery backlog for the reconciliation sweep to discover.
    pub(crate) async fn recover_aborted_admission(
        &self,
        record: &talos_store::session::SessionBinding,
    ) -> TalosResult<()> {
        let Some(owner) = self.core.session_owner() else {
            return Ok(());
        };
        let gate = &self.core.session_gate;
        if self.core.is_management_only() || gate.is_reserved(&record.id) {
            return Ok(());
        }
        let session = self.sessions.build_agent_session_context(record).await?;
        self.core.recover_aborted_admission(session, owner).await
    }

    async fn session_needs_reconciliation(&self, session_id: &str) -> TalosResult<bool> {
        let Some(store) = &self.core.execution_store else {
            return Ok(false);
        };
        store.session_needs_reconciliation(session_id).await
    }

    async fn reconcile_session_owned(&self, session_id: &str) -> TalosResult<(bool, bool)> {
        if self.core.is_management_only()
            || self.delivery.has_stream(session_id)
            || !self.session_needs_reconciliation(session_id).await?
        {
            return Ok((false, false));
        }
        // Private roots have no public Session binding or delivery stream.
        // Use the same owner and orphan reservation as ordinary Harness repair.
        if let Some(store) = &self.core.execution_store {
            if store.is_swarm_private_session(session_id).await? {
                let Some(scope) = store.session_scope(session_id).await? else {
                    return Ok((false, false));
                };
                let state = self.core.durable_state(&scope).await?;
                if state.active_turn.is_some() {
                    return Ok((false, false));
                }
                store
                    .reconcile_swarm_delivery(&scope, state.history_cursor.history_generation)
                    .await?;
                return Ok((true, false));
            }
        }
        let Some(record) = self.sessions.load_binding(session_id).await? else {
            return Ok((false, false));
        };
        if self
            .sessions
            .ensure_execution_supported(&record.id)
            .await
            .is_err()
        {
            return Ok((false, false));
        }
        self.refresh_execution_state(&record).await?;
        let settled_primary = self.settle_pending_if_idle_locked(session_id).await?;
        Ok((true, settled_primary))
    }

    /// Reconcile pending delivery or settlements when caller holds `SessionOwner` and `SessionGate`.
    pub(crate) async fn reconcile_session_if_needed(&self, session_id: &str) -> TalosResult<bool> {
        let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
        self.reconcile_session_owned(session_id)
            .await
            .map(|(reconciled, _)| reconciled)
    }

    /// Reconcile on mutating ownership acquisition when no local Turn holds `SessionGate`.
    pub(crate) async fn reconcile_session_on_acquisition(
        &self,
        session_id: &str,
    ) -> TalosResult<bool> {
        let (reconciled, settled_primary) = {
            let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
            if self.delivery.has_stream(session_id)
                || self.core.session_gate.is_reserved(session_id)
            {
                return Ok(false);
            }
            self.reconcile_session_owned(session_id).await?
        };
        if settled_primary {
            if let Err(error) = self.advance_primary_user_queue(session_id).await {
                talos_logging::report_error(&error);
            }
        }
        self.dispatch_agent_operations().await;
        Ok(reconciled)
    }

    /// Non-blocking owner reconciliation for one session (`try_pin` skips foreign-held sessions).
    pub(crate) async fn reconcile_session_delivery_if_owned(
        &self,
        session_id: &str,
    ) -> TalosResult<bool> {
        let (reconciled, settled_primary) = {
            let _lease = if let Some(owner) = self.core.session_owner() {
                let Some(lease) = owner.try_pin(session_id)? else {
                    return Ok(false);
                };
                if !lease.can_reconcile() {
                    return Ok(false);
                }
                Some(lease)
            } else {
                None
            };
            let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
            if self.delivery.has_stream(session_id)
                || self.core.session_gate.is_reserved(session_id)
            {
                return Ok(false);
            }
            self.reconcile_session_owned(session_id).await?
        };
        if settled_primary {
            if let Err(error) = self.advance_primary_user_queue(session_id).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(reconciled)
    }

    /// Bounded sweep across sessions with undelivered events, unsettled effects, or orphaned turns.
    pub(crate) async fn reconcile_interrupted_deliveries(&self) -> TalosResult<usize> {
        let Some(store) = &self.core.execution_store else {
            return Ok(0);
        };
        self.settle_detached_requests().await?;
        // Serialize page selection across clones, never Session ownership or settlement.
        let candidates = {
            let mut after = self.reconciliation_after.lock().await;
            let (ids, next) = store
                .sessions_needing_reconciliation(after.as_deref())
                .await?;
            *after = next;
            ids
        };
        let mut reconciled = 0usize;
        for session_id in candidates {
            match self.reconcile_session_delivery_if_owned(&session_id).await {
                Ok(true) => reconciled += 1,
                Ok(false) => {}
                Err(error) if error.is_code(ErrorCode::SessionHeld) => {}
                Err(error) => talos_logging::report_error(&error),
            }
        }
        // A crash after source settlement can leave only the operation pending,
        // with no Session on this page. Sweep once, outside all Session leases.
        self.dispatch_agent_operations().await;
        Ok(reconciled)
    }
}

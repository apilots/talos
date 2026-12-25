use agent_protocol::{
    AgentSessionContext, AgentSessionEventsParams, AgentSessionEventsResult,
    AgentSessionForkParams, AgentSessionTitleParams, AgentSessionTitleResult, DreamMemoryParams,
    DreamMemoryResult, NodeEnvironment, SessionExecutionState,
};
use talos_agent_api::AgentTurnRef;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;

use super::driver::{execution_unavailable, invalid_request};
use super::{session_instance_key, AgentExecutionDriver};
use crate::turns::session_gate::SessionGate;

pub(crate) enum SessionMaintenance {
    Clear,
    Retire,
}

pub(crate) async fn durable_state_with(
    session_gate: &SessionGate,
    session_owner: Option<&talos_run_control::SessionOwner>,
    execution_store: Option<&std::sync::Arc<SqliteExecutionStore>>,
    environment: Option<&std::sync::Arc<dyn NodeEnvironment>>,
    harnesses: Option<&crate::agents::InstanceHarnesses>,
    management_only: bool,
    session: &AgentSessionContext,
) -> TalosResult<SessionExecutionState> {
    let mut marker = session_gate.read(session)?;
    let state = if let Some(store) = execution_store {
        let saved = store
            .saved_session(session)
            .await?
            .unwrap_or_else(|| session.clone());
        store.execution_state(&saved).await?
    } else if let Some(env) = environment {
        env.read_session_execution_state(session.clone()).await?
    } else if let Some(harnesses) = harnesses {
        harnesses
            .harness(&session_instance_key(session))?
            .read_session_execution_state(session.clone())
            .await?
    } else {
        return Err(execution_unavailable());
    };
    if management_only {
        if let Some(state) = state {
            marker.active_turn = state.active_turn.or(marker.active_turn);
            marker.history_cursor = state.history_cursor;
        }
        return Ok(marker);
    }
    let Some(mut state) = state else {
        return Ok(marker);
    };
    if let (Some(session_owner), Some(store), Some(identity)) =
        (session_owner, execution_store, &state.active_turn)
    {
        if marker.active_turn.as_ref() == Some(identity) && !session_owner.holds_turn(identity) {
            match session_owner.pin(&session.session_id) {
                Ok(lease) => {
                    if let Some(reservation) =
                        session_gate.reserve_orphan(session, &marker, identity, session_owner)?
                    {
                        let (recovery_store, context, identity) =
                            (store.clone(), session.clone(), identity.clone());
                        let generation = marker.history_cursor.history_generation;
                        let recovered = tokio::spawn(async move {
                            let _guards = (lease, reservation);
                            recovery_store
                                .recover_interrupted_turn(&context, &identity, generation)
                                .await
                        })
                        .await
                        .map_err(|err| {
                            TalosError::internal_with_source(
                                "Recover interrupted execution Turn.",
                                err,
                            )
                        })??;
                        if recovered {
                            let saved = store
                                .saved_session(session)
                                .await?
                                .unwrap_or_else(|| session.clone());
                            state = store
                                .execution_state(&saved)
                                .await?
                                .unwrap_or_else(|| marker.clone());
                        }
                    }
                }
                Err(error) if error.is_code(ErrorCode::SessionHeld) => {}
                Err(error) => return Err(error),
            }
        }
    }
    if let Some(session_owner) = session_owner {
        if state.active_turn.is_none()
            && marker.coordinator_id.is_some()
            && (marker.active_turn.is_some() || state.history_cursor != marker.history_cursor)
        {
            match session_owner.pin(&session.session_id) {
                Ok(_lease) => {
                    marker = session_gate.read(session)?;
                    let current = if let Some(store) = execution_store {
                        let saved = store
                            .saved_session(session)
                            .await?
                            .unwrap_or_else(|| session.clone());
                        store.execution_state(&saved).await?
                    } else {
                        None
                    };
                    if let Some(current) = current {
                        state = current;
                        if state.active_turn.is_none() {
                            session_gate.reconcile_idle_journal(
                                session,
                                &marker,
                                &state.history_cursor,
                                session_owner,
                            )?;
                            marker = session_gate.read(session)?;
                        }
                    }
                }
                Err(error) if error.is_code(ErrorCode::SessionHeld) => {}
                Err(error) => return Err(error),
            }
        }
    }
    state.active_turn = state.active_turn.or(marker.active_turn);
    state.coordinator_id = marker.coordinator_id;
    state.handoff_ready = state.active_turn.is_none() && marker.handoff_ready;
    Ok(state)
}

pub(crate) async fn read_events_from(
    execution_store: Option<&std::sync::Arc<SqliteExecutionStore>>,
    environment: Option<&std::sync::Arc<dyn NodeEnvironment>>,
    #[cfg(any(test, feature = "test-support"))] test_faults: Option<
        &std::sync::Arc<crate::test_support::runtime::TestExecutionFaults>,
    >,
    mut params: AgentSessionEventsParams,
) -> TalosResult<AgentSessionEventsResult> {
    let result = if let Some(store) = execution_store {
        params.session = store
            .saved_session(&params.session)
            .await?
            .unwrap_or(params.session);
        store.read_events(params).await?
    } else if let Some(environment) = environment {
        environment.read_session_events(params).await?
    } else {
        return Err(execution_unavailable());
    };
    #[cfg(any(test, feature = "test-support"))]
    if let Some(faults) = test_faults {
        faults.maybe_pause_delivery(&result).await;
    }
    Ok(result)
}

impl AgentExecutionDriver {
    pub(crate) fn validate_coordinator_id(coordinator_id: &str) -> TalosResult<()> {
        if uuid::Uuid::parse_str(coordinator_id).is_err() {
            return Err(invalid_request());
        }
        Ok(())
    }

    pub(crate) fn holds_turn(&self, identity: &AgentTurnRef) -> bool {
        self.session_owner_opt()
            .is_some_and(|owner| owner.holds_turn(identity))
    }

    pub(crate) fn release_turn(&self, identity: &AgentTurnRef) {
        if let Some(owner) = self.session_owner_opt() {
            owner.release_turn(identity);
        }
    }

    pub(crate) async fn durable_state(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<SessionExecutionState> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            faults.maybe_pause_read_state(session).await;
            if let Some(fault) = &faults.read_state_fault {
                if let Some(state) = fault(session).await? {
                    return Ok(state);
                }
                return Err(execution_unavailable());
            }
        }
        let owner = self.session_owner_opt();
        durable_state_with(
            &self.session_gate,
            owner.as_ref(),
            self.execution_store.as_ref(),
            self.environment.as_ref(),
            self.harnesses.as_ref(),
            self.management_targets.is_some(),
            session,
        )
        .await
    }

    pub(crate) async fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            faults.maybe_pause_read_state(&session).await;
            if let Some(fault) = &faults.read_state_fault {
                return fault(&session).await;
            }
        }
        if self.execution_store.is_none() && self.environment.is_none() && self.harnesses.is_none()
        {
            return Err(execution_unavailable());
        }
        let session = self.validate_local_session(session, false)?;
        Ok(Some(self.durable_state(&session).await?))
    }

    pub(super) async fn read_session_events(
        &self,
        mut params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        params.session = self.validate_local_session(params.session, false)?;
        read_events_from(
            self.execution_store.as_ref(),
            self.environment.as_ref(),
            #[cfg(any(test, feature = "test-support"))]
            self.test_faults.as_ref(),
            params,
        )
        .await
    }

    pub(crate) async fn generate_session_title(
        &self,
        mut params: AgentSessionTitleParams,
    ) -> TalosResult<Option<AgentSessionTitleResult>> {
        params.session = self.validate_local_session(params.session, false)?;
        self.ensure_active()?;
        self.session_gate.check_owner(&params.session, None)?;
        let request = async {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(faults) = &self.test_faults {
                if let Some(error) = faults.take_title_fault() {
                    return Err(error);
                }
            }
            match self.harness(&session_instance_key(&params.session)) {
                Ok(harness) => harness.generate_session_title(params).await,
                Err(error)
                    if error.is_code(ErrorCode::ResourceNotFound)
                        || error.is_code(ErrorCode::ServiceUnavailable) =>
                {
                    let Some(store) = &self.execution_store else {
                        return Err(error);
                    };
                    params.session = store.saved_session(&params.session).await?.ok_or(error)?;
                    store.read_session_title(&params).await
                }
                Err(error) => Err(error),
            }
        };
        tokio::select! {
            biased;
            _ = self.stopped.cancelled() => Err(execution_unavailable()),
            result = request => result,
        }
    }

    pub(crate) async fn form_dream_memory(
        &self,
        mut params: DreamMemoryParams,
    ) -> TalosResult<DreamMemoryResult> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        let session = self.validate_local_session(params.session, true)?;
        params.session = session.clone();
        let _owner = self
            .session_owner_opt()
            .map(|owner| owner.pin(&session.session_id))
            .transpose()?;
        let _reflection = self.session_gate.reflection(&session, &peer)?;
        let bind = self.default_binder();
        let _resources = bind(&session).await?;
        let harness = self.harness(&session_instance_key(&session))?;
        let result = tokio::select! {
            biased;
            _ = self.stopped.cancelled() => Err(execution_unavailable()),
            result = harness.form_dream_memory(params) => result,
        };
        if let Err(error) = &result {
            if error.is_code(ErrorCode::RunCleanupUnconfirmed) {
                self.session_gate
                    .mark_maintenance_cleanup_unconfirmed(&session.session_id)?;
            }
        }
        result
    }

    pub(crate) async fn reserve_binding_update(
        &self,
        session: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<impl Send> {
        let cursor = self.durable_state(session).await?.into_idle_cursor()?;
        self.session_gate.binding_update(session, peer, cursor)
    }

    pub(crate) async fn maintain_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        operation: SessionMaintenance,
        before_clear: Option<super::MaintenanceBeforeCommit>,
    ) -> TalosResult<()> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        let require_live = !matches!(operation, SessionMaintenance::Retire);
        let session = self.validate_local_session(session, require_live)?;
        #[cfg(any(test, feature = "test-support"))]
        if matches!(
            operation,
            SessionMaintenance::Clear | SessionMaintenance::Retire
        ) {
            if let Some(fault) = self
                .test_faults
                .as_ref()
                .and_then(|faults| faults.clear_fault.as_ref())
            {
                fault(&session.session_id).await?;
            }
        }
        let _owner = self
            .session_owner_opt()
            .map(|owner| owner.pin(&session.session_id))
            .transpose()?;
        let cursor = self.durable_state(&session).await?.into_idle_cursor()?;
        let _reservation = self.session_gate.maintenance(&session, &peer, &cursor)?;
        if let Some(check) = before_clear {
            check.await?;
        }
        let result = match (&operation, self.harness(&session_instance_key(&session))) {
            (SessionMaintenance::Clear, Ok(harness)) => {
                harness.clear_session(session.clone(), expected).await
            }
            (SessionMaintenance::Retire, Ok(harness)) => {
                harness.retire_session(session.clone(), expected).await
            }
            (SessionMaintenance::Retire, Err(error))
                if error.is_code(ErrorCode::ResourceNotFound)
                    || error.is_code(ErrorCode::ServiceUnavailable) =>
            {
                let (Some(store), Some(worktrees)) = (&self.execution_store, &self.worktrees)
                else {
                    return Err(error);
                };
                if !store.is_retired(&session.session_id).await? {
                    cursor.ensure_matches(&expected)?;
                }
                let _workspace = worktrees.execution_guard().await?;
                let saved = store.saved_session(&session).await?;
                store.retire(saved.as_ref().unwrap_or(&session)).await
            }
            (_, Err(error)) => return Err(error),
        };
        if let Err(error) = &result {
            if error.is_code(ErrorCode::RunCleanupUnconfirmed) {
                self.session_gate
                    .mark_maintenance_cleanup_unconfirmed(&session.session_id)?;
            }
        }
        result?;
        if matches!(operation, SessionMaintenance::Retire) {
            self.forget_queue(&session.session_id)?;
        }
        if let Some(store) = &self.execution_store {
            let saved = store
                .saved_session(&session)
                .await?
                .unwrap_or_else(|| session.clone());
            if let Some(state) = store.execution_state(&saved).await? {
                self.session_gate
                    .reset_cursor(&session, state.history_cursor)?;
            }
        }
        Ok(())
    }

    pub(crate) async fn fork_session_history(
        &self,
        mut params: AgentSessionForkParams,
    ) -> TalosResult<i64> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        if params.source.provider_kind != params.target.provider_kind
            || params.source.bound_agent_id != params.target.bound_agent_id
            || params.target.workspace.user_id != params.source.workspace.user_id
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Agent Session fork binding does not match request",
            ));
        }
        if params.source.bound_agent_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
        params.source = self.validate_local_session(params.source, true)?;
        params.target = self.validate_local_session(params.target, true)?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            faults.maybe_pause_fork(&params.target.session_id).await;
        }
        let harness = self.harness(&session_instance_key(&params.source))?;
        let target_exists = match &self.execution_store {
            Some(store) => store.saved_session(&params.target).await?.is_some(),
            None => false,
        };
        let lock_source = harness.capabilities().native_sessions && !target_exists;
        let owner = self.session_owner_opt();
        let (_first_owner, _second_owner) = if lock_source {
            let (first_id, second_id) = if params.source.session_id < params.target.session_id {
                (
                    params.source.session_id.as_str(),
                    params.target.session_id.as_str(),
                )
            } else {
                (
                    params.target.session_id.as_str(),
                    params.source.session_id.as_str(),
                )
            };
            (
                owner
                    .as_ref()
                    .map(|owner| owner.pin(first_id))
                    .transpose()?,
                owner
                    .as_ref()
                    .map(|owner| owner.pin(second_id))
                    .transpose()?,
            )
        } else {
            (
                owner
                    .as_ref()
                    .map(|owner| owner.pin(&params.target.session_id))
                    .transpose()?,
                None,
            )
        };
        let _reservations = self.session_gate.fork_sessions(
            lock_source.then_some(&params.source),
            &params.target,
            &peer,
        )?;
        harness.fork_session_history(params).await
    }
}

impl super::TurnService {
    async fn session_needs_reconciliation(&self, session_id: &str) -> TalosResult<bool> {
        let Some(store) = &self.execution.execution_store else {
            return Ok(false);
        };
        store.session_needs_reconciliation(session_id).await
    }

    async fn reconcile_session_owned(&self, session_id: &str) -> TalosResult<bool> {
        if self.is_management_only()
            || self.execution.has_delivery_stream(session_id)
            || !self.session_needs_reconciliation(session_id).await?
        {
            return Ok(false);
        }
        let Some(record) = self.execution.sessions.load_binding(session_id).await? else {
            return Ok(false);
        };
        if self
            .execution
            .sessions
            .ensure_execution_supported(&record.id)
            .await
            .is_err()
        {
            return Ok(false);
        }
        self.refresh_execution_state(&record).await?;
        self.settle_pending_if_idle(session_id).await?;
        Ok(true)
    }

    /// Reconcile pending delivery or settlements when caller holds `SessionOwner` and `SessionGate`.
    pub(crate) async fn reconcile_session_if_needed(&self, session_id: &str) -> TalosResult<bool> {
        let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
        self.reconcile_session_owned(session_id).await
    }

    /// Reconcile on mutating ownership acquisition when no local Turn holds `SessionGate`.
    pub(crate) async fn reconcile_session_on_acquisition(
        &self,
        session_id: &str,
    ) -> TalosResult<bool> {
        let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
        if self.execution.has_delivery_stream(session_id)
            || self.execution.session_gate().is_reserved(session_id)
        {
            return Ok(false);
        }
        self.reconcile_session_owned(session_id).await
    }

    /// Non-blocking owner reconciliation for one session (`try_pin` skips foreign-held sessions).
    pub(crate) async fn reconcile_session_delivery_if_owned(
        &self,
        session_id: &str,
    ) -> TalosResult<bool> {
        let _lease = if let Some(owner) = self.session_owner() {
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
        if self.execution.has_delivery_stream(session_id)
            || self.execution.session_gate().is_reserved(session_id)
        {
            return Ok(false);
        }
        self.reconcile_session_owned(session_id).await
    }

    /// Bounded sweep across sessions with undelivered events, unsettled effects, or orphaned turns.
    pub(crate) async fn reconcile_interrupted_deliveries(&self) -> TalosResult<usize> {
        let Some(store) = &self.execution.execution_store else {
            return Ok(0);
        };
        let candidates = store.sessions_needing_reconciliation().await?;
        let mut reconciled = 0usize;
        for session_id in candidates {
            match self.reconcile_session_delivery_if_owned(&session_id).await {
                Ok(true) => reconciled += 1,
                Ok(false) => {}
                Err(error) if error.is_code(ErrorCode::SessionHeld) => {}
                Err(error) => talos_logging::report_error(&error),
            }
        }
        Ok(reconciled)
    }
}

use agent_protocol::{
    AgentHarness, AgentSessionContext, AgentSessionEventsParams, AgentSessionEventsResult,
    SessionExecutionState,
};
use talos_agent_api::AgentTurnRef;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;

use super::driver::{execution_unavailable, invalid_request};
use super::{session_instance_key, Execution, ExecutionCore};
use crate::session_gate::SessionGate;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SessionMaintenance {
    Close,
    Clear,
    Retire,
}

pub async fn durable_state_with(
    session_gate: &SessionGate,
    session_owner: Option<&talos_run_control::SessionOwner>,
    execution_store: Option<&std::sync::Arc<SqliteExecutionStore>>,
    management_only: bool,
    session: &AgentSessionContext,
) -> TalosResult<SessionExecutionState> {
    let mut marker = session_gate.read(session)?;
    let store = execution_store.ok_or_else(execution_unavailable)?;
    let saved = store
        .saved_session(session)
        .await?
        .unwrap_or_else(|| session.clone());
    let state = store.execution_state(&saved).await?;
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

pub async fn read_events_from(
    execution_store: Option<&std::sync::Arc<SqliteExecutionStore>>,
    #[cfg(any(test, feature = "test-support"))] test_faults: Option<
        &std::sync::Arc<crate::test_support::runtime::TestExecutionFaults>,
    >,
    params: AgentSessionEventsParams,
) -> TalosResult<AgentSessionEventsResult> {
    let result = execution_store
        .ok_or_else(execution_unavailable)?
        .read_history_events(params)
        .await?;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(faults) = test_faults {
        faults.maybe_pause_delivery(&result).await;
    }
    Ok(result)
}

impl ExecutionCore {
    pub fn validate_coordinator_id(coordinator_id: &str) -> TalosResult<()> {
        if uuid::Uuid::parse_str(coordinator_id).is_err() {
            return Err(invalid_request());
        }
        Ok(())
    }

    pub(crate) fn holds_turn(&self, identity: &AgentTurnRef) -> bool {
        self.session_owner()
            .is_some_and(|owner| owner.holds_turn(identity))
    }

    pub(crate) fn release_turn(&self, identity: &AgentTurnRef) {
        if let Some(owner) = self.session_owner() {
            owner.release_turn(identity);
        }
    }

    pub async fn durable_state(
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
        let owner = self.session_owner();
        durable_state_with(
            &self.session_gate,
            owner.as_ref(),
            self.execution_store.as_ref(),
            self.management_targets.is_some(),
            session,
        )
        .await
    }

    pub(crate) async fn read_store_execution_state(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        let store = self
            .execution_store
            .as_ref()
            .ok_or_else(execution_unavailable)?;
        let saved = store
            .saved_session(session)
            .await?
            .unwrap_or_else(|| session.clone());
        store.execution_state(&saved).await
    }

    pub async fn read_session_execution_state(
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
        if self.execution_store.is_none() {
            return Err(execution_unavailable());
        }
        let session = self.validate_local_session(session, false)?;
        Ok(Some(self.durable_state(&session).await?))
    }

    pub async fn read_session_events(
        &self,
        mut params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        params.session = self.validate_local_session(params.session, false)?;
        read_events_from(
            self.execution_store.as_ref(),
            #[cfg(any(test, feature = "test-support"))]
            self.test_faults.as_ref(),
            params,
        )
        .await
    }

    pub(crate) async fn reserve_binding_update(
        &self,
        session: &AgentSessionContext,
        peer: &str,
    ) -> TalosResult<impl Send> {
        let cursor = self.durable_state(session).await?.into_idle_cursor()?;
        self.session_gate.binding_update(session, peer, cursor)
    }

    pub async fn fork_session_history(
        &self,
        source: AgentSessionContext,
        target: AgentSessionContext,
        at_turn_id: String,
    ) -> TalosResult<i64> {
        let peer = self.require_peer_id()?;
        Self::validate_coordinator_id(&peer)?;
        if source.provider_kind != target.provider_kind
            || source.bound_agent_id != target.bound_agent_id
            || target.workspace.user_id != source.workspace.user_id
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Agent Session fork binding does not match request",
            ));
        }
        if source.bound_agent_id.is_some() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Fork is available for ordinary Provider Sessions only.",
            ));
        }
        let source = self.validate_local_session(source, false)?;
        let target = self.validate_local_session(target, false)?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            faults.maybe_pause_fork(&target.session_id).await;
        }
        let store = self
            .execution_store
            .as_ref()
            .ok_or_else(execution_unavailable)?;
        let target_exists = store.saved_session(&target).await?.is_some();
        let harness = self.harness(&session_instance_key(&source));
        let native_sessions = match &harness {
            Ok(harness) => harness.capabilities().native_sessions,
            Err(_) if source.provider_kind == talos_types::AgentProviderKind::Kernel => false,
            Err(error) => {
                if target_exists {
                    false
                } else {
                    return Err(error.clone());
                }
            }
        };
        let lock_source = native_sessions && !target_exists;
        let owner = self.session_owner();
        let (_first_owner, _second_owner) = if lock_source {
            let (first_id, second_id) = if source.session_id < target.session_id {
                (source.session_id.as_str(), target.session_id.as_str())
            } else {
                (target.session_id.as_str(), source.session_id.as_str())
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
                    .map(|owner| owner.pin(&target.session_id))
                    .transpose()?,
                None,
            )
        };
        let _reservations =
            self.session_gate
                .fork_sessions(lock_source.then_some(&source), &target, &peer)?;
        fork_execution_history(store, harness.ok().as_deref(), source, target, &at_turn_id).await
    }
}

pub async fn fork_execution_history(
    store: &SqliteExecutionStore,
    harness: Option<&dyn AgentHarness>,
    source: AgentSessionContext,
    target: AgentSessionContext,
    at_turn_id: &str,
) -> TalosResult<i64> {
    if source.bound_agent_id.is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Fork is available for ordinary Provider Sessions only.",
        ));
    }
    let source = store.saved_session(&source).await?.unwrap_or(source);
    let mut target = store.saved_session(&target).await?.unwrap_or(target);
    if target.provider_kind != source.provider_kind
        || target.bound_agent_id != source.bound_agent_id
        || target.workspace.user_id != source.workspace.user_id
        || target.workspace.workspace_id != source.workspace.workspace_id
    {
        return Err(TalosError::authorization_denied());
    }
    target.definition = source.definition.clone();
    target.workspace = source.workspace.clone();
    let prepared = match store
        .prepare_session_fork(&source, &target, at_turn_id)
        .await?
    {
        talos_store::SessionFork::Replayed(cutoff) => return Ok(cutoff),
        talos_store::SessionFork::Prepared(prepared) => prepared,
    };
    if let Some(harness) = harness.filter(|harness| harness.capabilities().native_sessions) {
        // Native forks inherit the cwd, but a checkout belongs to one Session.
        if store
            .worktree_binding(&source.workspace.user_id, &source.session_id)
            .await?
            .is_some()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Cannot fork a native Session bound to a managed worktree.",
            ));
        }
        harness
            .fork_native_session(source.clone(), target.clone(), at_turn_id.to_owned())
            .await?;
    }
    prepared.commit().await
}

impl Execution {
    pub async fn maintain_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        operation: SessionMaintenance,
        before_clear: Option<super::MaintenanceBeforeCommit>,
    ) -> TalosResult<()> {
        let peer = self.core.require_peer_id()?;
        ExecutionCore::validate_coordinator_id(&peer)?;
        let require_live = !matches!(operation, SessionMaintenance::Retire);
        let session = self.core.validate_local_session(session, require_live)?;
        #[cfg(any(test, feature = "test-support"))]
        if matches!(
            operation,
            SessionMaintenance::Clear | SessionMaintenance::Retire
        ) {
            if let Some(fault) = self
                .core
                .test_faults
                .as_ref()
                .and_then(|faults| faults.clear_fault.as_ref())
            {
                fault(&session.session_id).await?;
            }
        }
        let owner = self.core.pin_session(&session.session_id)?;
        let cursor = self
            .core
            .durable_state(&session)
            .await?
            .into_idle_cursor()?;
        // Only destructive maintenance invalidates the bound Session.
        let reservation = match operation {
            SessionMaintenance::Close => {
                self.core
                    .session_gate
                    .binding_update(&session, &peer, cursor.clone())?
            }
            SessionMaintenance::Clear | SessionMaintenance::Retire => self
                .core
                .session_gate
                .maintenance(&session, &peer, &cursor)?,
        };
        // A successful Store reset may have preceded a crash while updating the marker.
        // Reuse the original cursor so Harness replay cannot advance the generation twice.
        let retry = reservation.cleanup_retry(operation, owner.as_ref())?;
        let expected = retry
            .as_ref()
            .map_or(expected, |cleanup| cleanup.cursor.clone());
        if let Some(check) = before_clear {
            check.await?;
        }
        let replay = retry.as_ref().filter(|retry| retry.provider_completed());
        let result = match (
            &operation,
            self.core.harness(&session_instance_key(&session)),
        ) {
            (_, Ok(harness))
                if retry.is_some()
                    && replay.is_none()
                    && harness.capabilities().native_sessions =>
            {
                return Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Native Session cleanup requires confirmation from the original Provider.",
                ));
            }
            (_, Ok(harness)) => {
                let call = match operation {
                    SessionMaintenance::Close => harness.close_session(session.clone(), expected),
                    SessionMaintenance::Clear => harness.clear_session(session.clone(), expected),
                    SessionMaintenance::Retire => harness.retire_session(session.clone(), expected),
                };
                if let Some(retry) = replay {
                    retry.resume_store(call).await
                } else {
                    reservation
                        .track_cleanup(
                            super::session_gate::CleanupOperation::Session(operation),
                            call,
                        )
                        .await
                }
            }
            (SessionMaintenance::Retire, Err(error))
                if (retry.is_none() || replay.is_some())
                    && (error.is_code(ErrorCode::ResourceNotFound)
                        || error.is_code(ErrorCode::ServiceUnavailable)
                        || (replay.is_some() && error.is_code(ErrorCode::ProviderUnavailable))) =>
            {
                let (Some(store), Some(workspace_lock)) =
                    (&self.core.execution_store, &self.core.workspace_lock)
                else {
                    return Err(error);
                };
                if !store.is_retired(&session.session_id).await? {
                    cursor.ensure_matches(&expected)?;
                }
                let _workspace = workspace_lock().await?;
                let saved = store.saved_session(&session).await?;
                store.retire(saved.as_ref().unwrap_or(&session)).await
            }
            (_, Err(error)) => return Err(error),
        };
        result?;
        if matches!(operation, SessionMaintenance::Close) {
            return Ok(());
        }
        if matches!(operation, SessionMaintenance::Retire) {
            self.queue.forget(&session.session_id)?;
        }
        if let Some(store) = &self.core.execution_store {
            let saved = store
                .saved_session(&session)
                .await?
                .unwrap_or_else(|| session.clone());
            if let Some(state) = store.execution_state(&saved).await? {
                self.core.session_gate.reset_cursor(
                    &session,
                    state.history_cursor,
                    retry.as_ref(),
                )?;
            }
        }
        Ok(())
    }
}

impl ExecutionCore {
    pub(crate) async fn inspect_session(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.test_faults {
            if let Some(result) = faults.read_override(session).await {
                return result;
            }
        }
        self.session_gate
            .inspect_session(
                self.execution_store.as_ref(),
                self.environment.is_some(),
                self.management_targets.is_some(),
                &self.stopped,
                session,
            )
            .await
    }

    pub async fn recover_aborted_admission(
        &self,
        session: AgentSessionContext,
        owner: talos_run_control::SessionOwner,
    ) -> TalosResult<()> {
        let gate = &self.session_gate;
        let observed = gate.read(&session)?;
        let Some(identity) = &observed.active_turn else {
            return Ok(());
        };
        if identity.session_id != session.session_id || owner.holds_turn(identity) {
            return Ok(());
        }

        // Recheck the exact marker under the OS lease. In-process reservations
        // and retained Turns are independently fenced by reconcile_idle_journal.
        let _lease = owner.pin(&session.session_id)?;
        let cursor = match self.read_store_execution_state(&session).await? {
            Some(state) if state.active_turn.is_some() => return Ok(()),
            Some(state) => state.history_cursor,
            None => Default::default(),
        };
        if cursor == observed.history_cursor {
            gate.reconcile_idle_journal(&session, &observed, &cursor, &owner)?;
        }
        Ok(())
    }
}

/// Local journal queries stop with their execution host. Committed writes use
/// their existing transaction and settlement rules instead.
pub async fn while_running<T>(
    stopped: &tokio_util::sync::CancellationToken,
    operation: impl std::future::Future<Output = TalosResult<T>>,
) -> TalosResult<T> {
    tokio::select! {
        biased;
        _=stopped.cancelled()=>Err(talos_error::TalosError::new(talos_error::ErrorCode::ServiceUnavailable,"Execution entry has stopped.")),
        result=operation=>result,
    }
}

impl SessionGate {
    /// Read committed facts without acquiring a lease or repairing an orphan.
    pub async fn inspect_session(
        &self,
        store: Option<&std::sync::Arc<SqliteExecutionStore>>,
        has_environment: bool,
        management_only: bool,
        stopped: &tokio_util::sync::CancellationToken,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        if store.is_none() && !has_environment {
            return Ok(None);
        }
        while_running(
            stopped,
            durable_state_with(self, None, store, management_only, session),
        )
        .await
        .map(Some)
    }
}

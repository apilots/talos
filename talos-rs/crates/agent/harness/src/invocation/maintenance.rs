use std::sync::Arc;
use std::time::Duration;

use dashmap::mapref::entry::Entry;
use futures_util::{stream::FuturesUnordered, StreamExt};
use talos_agent_api::AgentStopReason;
use talos_error::TalosError;
use talos_run_control::{
    ActiveRunControl, CancellationPolicy, RunControlScope, RunTaskCompletion, RunTermination,
};
use uuid::Uuid;

use super::harness::{cancelled_before_start, PausedExecution};
use super::settlement::{
    cleanup_confirmed, cleanup_error, settle_completed, settle_failure, spawn_error,
};
use super::{
    ActiveOperation, DefaultAgentHarness, IdleMaintenanceMode, SessionCacheKey,
    SessionOperationKind, RUN_COMPLETION_TIMEOUT,
};
use talos_agent::{
    AgentContext, AgentOperationControl, AgentProvider, AgentResult, AgentRunExecution,
    AgentSession, AgentSessionContext, SessionCompactionParams,
};

// Dropping an Activity request must also release its idle Session reservation.
pub(super) struct ReplayReservation<'a, P: AgentProvider> {
    harness: &'a DefaultAgentHarness<P>,
    cache_key: SessionCacheKey,
    operation_id: String,
    pub(super) invocation_id: u64,
}

impl<P: AgentProvider> Drop for ReplayReservation<'_, P> {
    fn drop(&mut self) {
        self.harness.finish_session_operation(
            &self.cache_key,
            &self.operation_id,
            self.invocation_id,
            None,
        );
    }
}

impl<P> DefaultAgentHarness<P>
where
    P: AgentProvider,
{
    pub(super) fn reserve_replay_operation(
        &self,
        session: &AgentSessionContext,
    ) -> AgentResult<ReplayReservation<'_, P>> {
        let cache_key = SessionCacheKey::from(session);
        let (operation_id, invocation_id, _, _) =
            self.reserve_session_operation(&cache_key, false, None)?;
        Ok(ReplayReservation {
            harness: self,
            cache_key,
            operation_id,
            invocation_id,
        })
    }

    /// Native replay detaches the source. Exclude both in-flight Turns and
    /// settled interactions that still own an outstanding user action.
    pub(super) async fn reserve_native_replay(
        &self,
        session: &AgentSessionContext,
    ) -> AgentResult<ReplayReservation<'_, P>> {
        let reservation = self.reserve_replay_operation(session)?;
        if self
            .inner
            .execution_store
            .execution_state(session)
            .await?
            .is_some_and(|state| state.active_turn.is_some())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Native replay unexpectedly observed an active Turn without SessionGate exclusion.",
            ));
        }
        Ok(reservation)
    }

    /// Admit one user-requested compaction as a canonical Agent execution.
    pub async fn compact_session(&self, context: AgentContext) -> AgentResult<AgentRunExecution> {
        self.validate_session_context(&context.session)?;
        if !self.inner.capabilities.context_compaction {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!(
                    "provider `{}` does not support capability `contextCompaction`",
                    self.inner.key
                ),
            ));
        }
        let command = agent_protocol::AgentExecutionCommand::Compaction {
            context: Box::new(context.clone()),
        };
        if let Some(events) = self
            .inner
            .execution_store
            .admission(&context.session, &context.identity(), &command)
            .await?
        {
            return crate::admission::replay_admitted_events(
                self.inner.execution_store.clone(),
                context.session,
                events,
            )
            .await;
        }
        let identity = context.identity();
        let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: identity.session_id.clone(),
            operation_id: format!("compaction_{}", Uuid::new_v4().simple()),
        }));
        let (paused, execution) = self
            .pause_execution(&context, command, control, None)
            .await?;
        tokio::spawn(self.clone().drive_compaction(paused, context));
        Ok(execution)
    }

    pub(super) async fn prepare_idle_maintenance(
        &self,
        session: AgentSessionContext,
        expected: &talos_types::SessionHistoryCursor,
        mode: IdleMaintenanceMode,
    ) -> AgentResult<Option<AgentSessionContext>> {
        let session = self.maintenance_scope(session).await?;
        if matches!(mode, IdleMaintenanceMode::Retire)
            && self
                .inner
                .execution_store
                .is_retired(&session.session_id)
                .await?
        {
            self.inner
                .execution_store
                .reclaim_cleared_log(&session)
                .await?;
            return Ok(None);
        }
        let cursor = self
            .inner
            .execution_store
            .execution_state(&session)
            .await?
            .map(agent_protocol::SessionExecutionState::into_idle_cursor)
            .transpose()?
            .unwrap_or_default();
        if matches!(mode, IdleMaintenanceMode::Clear)
            && cursor.is_cleared_successor_of(expected.history_generation)
        {
            self.inner
                .execution_store
                .reclaim_cleared_log(&session)
                .await?;
            return Ok(None);
        }
        cursor.ensure_matches(expected)?;
        Ok(Some(session))
    }

    /// Delete reconstructable Provider-owned state for one idle Session.
    pub async fn clear_session(&self, params: AgentSessionContext) -> AgentResult<()> {
        self.run_session_operation(params, SessionOperationKind::Clear)
            .await
    }

    /// Release live Provider resources for one idle Session.
    pub async fn close_session(&self, params: AgentSessionContext) -> AgentResult<()> {
        self.run_session_operation(params, SessionOperationKind::Close)
            .await
    }

    /// Stop admission and settle active operations without closing Provider resources.
    pub async fn stop_execution(&self, timeout: Duration) -> AgentResult<()> {
        let deadline = self.stop_admission(timeout).await;
        self.stop_operations(deadline).await
    }

    async fn stop_admission(&self, timeout: Duration) -> tokio::time::Instant {
        self.inner.idle_stop.cancel();
        let _gate = self.inner.admission_gate.lock().await;
        self.inner
            .accepting
            .store(false, std::sync::atomic::Ordering::Release);
        tokio::time::Instant::now() + timeout
    }

    async fn stop_operations(&self, deadline: tokio::time::Instant) -> AgentResult<()> {
        let force_cleanup = self.inner.provider.force_session_cleanup_on_shutdown();
        let active = self
            .inner
            .active
            .iter()
            .map(|operation| operation_control(operation.value()))
            .collect::<Vec<_>>();
        let stops = active.into_iter().map(|control| async move {
            let grace = deadline.saturating_duration_since(tokio::time::Instant::now());
            let timed_out = || {
                TalosError::new(
                    talos_error::ErrorCode::Timeout,
                    "Agent Harness shutdown timed out",
                )
            };
            // Polling settle starts cancellation even when an independent process has no grace left.
            if grace.is_zero() && !force_cleanup {
                return Err(timed_out());
            }
            let settlement = tokio::time::timeout_at(
                deadline,
                control.settle(RunTermination::Cancelled {
                    policy: CancellationPolicy { grace },
                }),
            )
            .await
            .map_err(|_| timed_out())?;
            if !cleanup_confirmed(&settlement) {
                return Err(cleanup_error(&settlement));
            }
            Ok(())
        });
        let mut failure = None;
        run_shutdown_steps(stops, force_cleanup, &mut failure).await?;

        loop {
            let active_changed = self.inner.active_changed.notified();
            tokio::pin!(active_changed);
            active_changed.as_mut().enable();
            // A failed concurrent close can restore an older cleanup reservation.
            let mut pending = false;
            let live = self.inner.active.iter().any(|entry| match entry.value() {
                ActiveOperation::CleanupPending { .. }
                | ActiveOperation::MaintenanceCleanupPending { .. }
                    if force_cleanup =>
                {
                    pending = true;
                    false
                }
                _ => true,
            });
            if !live {
                if pending {
                    failure.get_or_insert_with(|| {
                        TalosError::new(
                            talos_error::ErrorCode::RunCleanupUnconfirmed,
                            "Agent cleanup is still pending at shutdown",
                        )
                    });
                }
                return failure.map_or(Ok(()), Err);
            }
            if tokio::time::timeout_at(deadline, active_changed)
                .await
                .is_err()
            {
                return Err(failure.unwrap_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::Timeout,
                        "Agent Harness shutdown timed out waiting for active operations",
                    )
                }));
            }
        }
    }

    /// Stop accepting new runs, let already-active runs finish within `timeout`,
    /// and release Provider resources once.
    pub async fn drain(&self, timeout: Duration) -> AgentResult<()> {
        {
            let _gate = self.inner.admission_gate.lock().await;
            self.inner
                .accepting
                .store(false, std::sync::atomic::Ordering::Release);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let active_changed = self.inner.active_changed.notified();
            tokio::pin!(active_changed);
            active_changed.as_mut().enable();
            if self.inner.active.is_empty() {
                break;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero()
                || tokio::time::timeout(remaining, active_changed)
                    .await
                    .is_err()
            {
                break;
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        self.shutdown(remaining.max(Duration::from_millis(50)))
            .await
    }

    /// Release Provider resources after the local execution phase has finished.
    pub async fn shutdown(&self, timeout: Duration) -> AgentResult<()> {
        let _shutdown_guard = self.inner.shutdown_lock.lock().await;
        if self
            .inner
            .shutdown_done
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(());
        }
        let deadline = self.stop_admission(timeout).await;
        let force_cleanup = self.inner.provider.force_session_cleanup_on_shutdown();
        let mut failure = match self.stop_operations(deadline).await {
            Ok(()) => None,
            Err(error) if force_cleanup => Some(error),
            Err(error) => return Err(error),
        };
        let cached_sessions = self
            .inner
            .sessions
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect::<Vec<_>>();
        let closes = cached_sessions
            .into_iter()
            .map(|(key, cached)| self.shutdown_session(key, cached, deadline));
        run_shutdown_steps(closes, force_cleanup, &mut failure).await?;
        record_shutdown_failure(&mut failure, self.shutdown_provider(deadline).await);
        if let Some(error) = failure {
            return Err(error);
        }
        self.inner
            .shutdown_done
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    async fn shutdown_provider(&self, deadline: tokio::time::Instant) -> AgentResult<()> {
        let operation_id = format!("shutdown_{}", Uuid::new_v4().simple());
        let control = Arc::new(ActiveRunControl::new(RunControlScope::ProcessOperation {
            operation_id,
        }));
        let provider = self.inner.provider.clone();
        let provider_control = AgentOperationControl::from_run_control(&control);
        let task = control
            .tasks()
            .spawn(move |_cancellation| async move {
                RunTaskCompletion::Confirmed(provider.shutdown(provider_control).await)
            })
            .map_err(spawn_error)?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let result = match tokio::time::timeout(remaining, task).await {
            Ok(result) => result.map_err(|error| {
                TalosError::from_source(
                    talos_error::ErrorCode::InternalError,
                    "Agent Provider shutdown task stopped",
                    error,
                )
            })?,
            Err(_) => {
                let settlement = control
                    .settle(RunTermination::Cancelled {
                        policy: CancellationPolicy {
                            grace: deadline.saturating_duration_since(tokio::time::Instant::now()),
                        },
                    })
                    .await;
                let provider_settlement = self
                    .inner
                    .provider_control
                    .settle(RunTermination::Cancelled {
                        policy: CancellationPolicy {
                            grace: deadline.saturating_duration_since(tokio::time::Instant::now()),
                        },
                    })
                    .await;
                if !cleanup_confirmed(&settlement) {
                    return Err(cleanup_error(&settlement));
                }
                if !cleanup_confirmed(&provider_settlement) {
                    return Err(cleanup_error(&provider_settlement));
                }
                return Err(TalosError::new(
                    talos_error::ErrorCode::Timeout,
                    "Agent Harness shutdown timed out",
                ));
            }
        };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let settlement = control
            .settle(RunTermination::Completed { timeout: remaining })
            .await;
        if !cleanup_confirmed(&settlement) {
            return Err(cleanup_error(&settlement));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let provider_settlement = self
            .inner
            .provider_control
            .settle(if result.is_ok() {
                RunTermination::Completed { timeout: remaining }
            } else {
                RunTermination::Cancelled {
                    policy: CancellationPolicy { grace: remaining },
                }
            })
            .await;
        if !cleanup_confirmed(&provider_settlement) {
            return Err(cleanup_error(&provider_settlement));
        }
        result
    }

    async fn shutdown_session(
        &self,
        cache_key: SessionCacheKey,
        cached: super::CachedSession<P::Session>,
        deadline: tokio::time::Instant,
    ) -> AgentResult<()> {
        let session_id = cached.context.session_id.clone();
        let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: session_id.clone(),
            operation_id: format!("shutdown_close_{}", Uuid::new_v4().simple()),
        }));
        let outcome = self
            .execute_session_operation(
                cached.session.clone(),
                SessionOperationKind::Close,
                control,
                deadline,
            )
            .await;
        let result = if cleanup_confirmed(&outcome.settlement) {
            outcome.result
        } else {
            Err(cleanup_error(&outcome.settlement))
        };
        if !self.inner.provider.force_session_cleanup_on_shutdown() {
            result.as_ref().map_err(Clone::clone)?;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let session_settlement = cached
            .control
            .settle(if result.is_ok() {
                RunTermination::Completed { timeout: remaining }
            } else {
                RunTermination::Cancelled {
                    policy: CancellationPolicy { grace: remaining },
                }
            })
            .await;
        if !cleanup_confirmed(&session_settlement) {
            return Err(cleanup_error(&session_settlement));
        }
        if !cleanup_confirmed(&outcome.settlement) {
            return result;
        }
        self.inner.sessions.remove_if(&cache_key, |_, current| {
            Arc::ptr_eq(&current.session, &cached.session)
        });
        result
    }

    async fn drive_compaction(self, mut paused: PausedExecution, context: AgentContext) {
        let identity = context.identity();
        let cache_key = SessionCacheKey::from(&context.session);
        let invocation_id = paused.invocation_id;
        if let Err(error) = paused.wait_for_start().await {
            drop(paused.pipeline);
            self.remove_exact(&cache_key, &identity, invocation_id);
            let _ = paused.settlement_tx.send(Err(error));
            return;
        }
        let PausedExecution {
            invocation_id,
            control,
            pipeline,
            provider_sink,
            settlement_tx,
            ..
        } = paused;
        let compaction = async {
            if control.cancellation().is_requested() {
                return Err(cancelled_before_start());
            }
            let session = self
                .session(context.session.clone(), &control, Some(invocation_id))
                .await?
                .session;
            let params = SessionCompactionParams {
                context,
                events: provider_sink.clone(),
                control: AgentOperationControl::from_run_control(&control),
            };
            control
                .tasks()
                .spawn(move |_cancellation| async move {
                    RunTaskCompletion::Confirmed(session.compact(params).await)
                })
                .map_err(spawn_error)?
                .await
                .map_err(|error| {
                    TalosError::from_source(
                        talos_error::ErrorCode::InternalError,
                        "Agent Provider compaction task stopped",
                        error,
                    )
                })?
        }
        .await;
        let lifecycle = control
            .settle(RunTermination::Completed {
                timeout: RUN_COMPLETION_TIMEOUT,
            })
            .await;
        if !cleanup_confirmed(&lifecycle) {
            if let Err(error) = compaction {
                talos_logging::report_error(&error);
            }
            drop(pipeline);
            self.mark_cleanup_pending(&cache_key, &identity, invocation_id, control, &lifecycle);
            let _ = settlement_tx.send(Err(cleanup_error(&lifecycle)));
            return;
        }
        let result = match compaction {
            Err(error) if error.is_code(talos_error::ErrorCode::RunCleanupUnconfirmed) => {
                Err(error)
            }
            _ if matches!(
                lifecycle.kind,
                talos_run_control::SettlementKind::Cancelled(_)
            ) =>
            {
                settle_failure(
                    &pipeline,
                    TalosError::new(
                        talos_error::ErrorCode::Cancelled,
                        "Agent compaction was interrupted",
                    ),
                    None,
                )
                .await
            }
            Ok(compaction) => {
                let mut metrics = pipeline.checkpoint().await.metrics;
                metrics.usage = compaction.usage;
                match provider_sink.update_metrics(metrics).await {
                    Ok(()) => settle_completed(&pipeline, AgentStopReason::EndTurn, None).await,
                    Err(error) => settle_failure(&pipeline, error, None).await,
                }
            }
            Err(error) => settle_failure(&pipeline, error, None).await,
        };
        drop(pipeline);
        self.remove_exact(&cache_key, &identity, invocation_id);
        let _ = settlement_tx.send(result);
    }

    pub(super) async fn run_session_operation(
        &self,
        params: AgentSessionContext,
        kind: SessionOperationKind,
    ) -> AgentResult<()> {
        self.validate_session_context(&params)?;
        let cache_key = SessionCacheKey::from(&params);
        let owner = crate::session_gate::cleanup_owner(&params)?;
        let (operation_id, invocation_id, control, previous_pending) = self
            .reserve_session_operation(
                &cache_key,
                matches!(kind, SessionOperationKind::Close),
                owner.as_ref().map(|owner| owner.operation_id()),
            )?;
        // Cold and repeated closes must not acquire a new Provider handle just to release it.
        if matches!(kind, SessionOperationKind::Close)
            && !self.inner.sessions.contains_key(&cache_key)
        {
            self.finish_session_operation(
                &cache_key,
                &operation_id,
                invocation_id,
                previous_pending,
            );
            return Ok(());
        }
        let cached = match self.session(params, &control, Some(invocation_id)).await {
            Ok(session) => session,
            Err(error) => {
                self.finish_session_operation(
                    &cache_key,
                    &operation_id,
                    invocation_id,
                    previous_pending,
                );
                return Err(error);
            }
        };
        let outcome = self
            .execute_session_operation(
                cached.session.clone(),
                kind.clone(),
                control.clone(),
                tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
            )
            .await;
        if !cleanup_confirmed(&outcome.settlement) {
            self.keep_session_cleanup_pending(&cache_key, &operation_id, invocation_id, control);
            return Err(cleanup_error(&outcome.settlement));
        }
        let result = outcome.result;
        if result.is_ok() && matches!(kind, SessionOperationKind::Close) {
            let session_settlement = cached
                .control
                .settle(RunTermination::Completed {
                    timeout: RUN_COMPLETION_TIMEOUT,
                })
                .await;
            if !cleanup_confirmed(&session_settlement) {
                self.keep_session_cleanup_pending(
                    &cache_key,
                    &operation_id,
                    invocation_id,
                    cached.control,
                );
                return Err(cleanup_error(&session_settlement));
            }
            self.inner.sessions.remove_if(&cache_key, |_, current| {
                Arc::ptr_eq(&current.session, &cached.session)
            });
        }
        self.finish_session_operation(
            &cache_key,
            &operation_id,
            invocation_id,
            if result.is_ok() {
                None
            } else {
                previous_pending
            },
        );
        if result.is_ok() {
            use crate::{session_gate, SessionMaintenance};
            let phase = match kind {
                SessionOperationKind::Close => Some(SessionMaintenance::Close),
                SessionOperationKind::Clear => Some(SessionMaintenance::Clear),
                SessionOperationKind::CancelWaiting(_) => None,
            };
            if let (Some(owner), Some(phase)) = (owner, phase) {
                owner.complete(session_gate::CleanupOperation::Session(phase))?;
            }
        }
        result
    }

    pub(super) fn reserve_session_operation(
        &self,
        cache_key: &SessionCacheKey,
        closing: bool,
        cleanup_id: Option<&str>,
    ) -> AgentResult<(String, u64, Arc<ActiveRunControl>, Option<ActiveOperation>)> {
        if !self
            .inner
            .accepting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        let operation_id = cleanup_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("session_operation_{}", Uuid::new_v4().simple()));
        let invocation_id = self.allocate_invocation_id();
        let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: cache_key.session_id.clone(),
            operation_id: operation_id.clone(),
        }));
        let reservation = ActiveOperation::Maintenance {
            operation_id: operation_id.clone(),
            invocation_id,
            control: control.clone(),
        };
        let previous = match self.inner.active.entry(cache_key.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(reservation);
                None
            }
            Entry::Occupied(mut entry)
                if closing
                    && self.inner.sessions.contains_key(cache_key)
                    && matches!(
                        entry.get(),
                        ActiveOperation::CleanupPending { .. }
                            | ActiveOperation::MaintenanceCleanupPending { .. }
                    ) =>
            {
                Some(entry.insert(reservation))
            }
            Entry::Occupied(entry) => {
                if matches!(
                    entry.get(),
                    ActiveOperation::CleanupPending { .. }
                        | ActiveOperation::MaintenanceCleanupPending { .. }
                ) {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::RunCleanupUnconfirmed,
                        format!(
                            "session `{}` has unconfirmed Agent cleanup",
                            cache_key.session_id
                        ),
                    ));
                }
                return Err(TalosError::new(
                    talos_error::ErrorCode::InternalError,
                    format!(
                        "session `{}` unexpectedly has an active Agent operation without SessionGate exclusion",
                        cache_key.session_id
                    ),
                ));
            }
        };
        if !self
            .inner
            .accepting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.finish_session_operation(cache_key, &operation_id, invocation_id, previous);
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Agent Harness is shutting down",
            ));
        }
        Ok((operation_id, invocation_id, control, previous))
    }

    pub(super) fn keep_session_cleanup_pending(
        &self,
        cache_key: &SessionCacheKey,
        operation_id: &str,
        invocation_id: u64,
        control: Arc<ActiveRunControl>,
    ) {
        self.finish_session_operation(
            cache_key,
            operation_id,
            invocation_id,
            Some(ActiveOperation::MaintenanceCleanupPending {
                invocation_id,
                control,
            }),
        );
    }

    /// Remove or replace only the operation that owns the current Session slot.
    pub(super) fn finish_session_operation(
        &self,
        cache_key: &SessionCacheKey,
        operation_id: &str,
        invocation_id: u64,
        replacement: Option<ActiveOperation>,
    ) {
        let Entry::Occupied(mut entry) = self.inner.active.entry(cache_key.clone()) else {
            return;
        };
        if !matches!(
            entry.get(),
            ActiveOperation::Maintenance {
                operation_id: current,
                invocation_id: current_id,
                ..
            } if current == operation_id && *current_id == invocation_id
        ) {
            return;
        }
        if let Some(next) = replacement {
            entry.insert(next);
        } else {
            entry.remove();
        }
        self.inner.active_changed.notify_waiters();
    }
}

fn operation_control(operation: &ActiveOperation) -> Arc<ActiveRunControl> {
    match operation {
        ActiveOperation::Reserved { control, .. }
        | ActiveOperation::CleanupPending { control, .. }
        | ActiveOperation::Maintenance { control, .. }
        | ActiveOperation::MaintenanceCleanupPending { control, .. } => control.clone(),
        ActiveOperation::Running(invocation) => invocation.control.clone(),
    }
}

// Independent processes share one deadline, even when a sibling fails cleanup.
async fn run_shutdown_steps(
    steps: impl Iterator<Item = impl std::future::Future<Output = AgentResult<()>>>,
    force_cleanup: bool,
    failure: &mut Option<TalosError>,
) -> AgentResult<()> {
    if force_cleanup {
        let mut steps = steps.collect::<FuturesUnordered<_>>();
        while let Some(result) = steps.next().await {
            record_shutdown_failure(failure, result);
        }
    } else {
        for step in steps {
            step.await?;
        }
    }
    Ok(())
}

fn record_shutdown_failure(first: &mut Option<TalosError>, result: AgentResult<()>) {
    let Err(error) = result else { return };
    if first.is_some() {
        talos_logging::report_error(&error);
    } else {
        *first = Some(error);
    }
}

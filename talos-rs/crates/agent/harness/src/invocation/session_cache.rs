use std::sync::atomic::Ordering;
use std::sync::Arc;

use dashmap::mapref::entry::Entry;
use talos_agent_api::{AgentContinuationRef, AgentTurnRef};
use talos_error::TalosError;
use talos_run_control::{
    ActiveRunControl, CancellationPolicy, RunControlScope, RunTaskCompletion, RunTermination,
};
use uuid::Uuid;

use super::settlement::{cleanup_confirmed, cleanup_error, spawn_error};
use super::{
    ActiveOperation, CachedSession, DefaultAgentHarness, SessionCacheKey, SessionOperationKind,
    SessionOperationOutcome, RUN_CANCELLATION_POLICY, RUN_COMPLETION_TIMEOUT,
};
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentResult, AgentSession, AgentSessionContext,
};

impl<P> DefaultAgentHarness<P>
where
    P: AgentProvider,
{
    pub(super) async fn start_provider(&self) -> AgentResult<()> {
        self.inner
            .provider_started
            .get_or_try_init(|| async {
                self.inner
                    .provider
                    .start(AgentOperationControl::from_run_control(
                        &self.inner.provider_control,
                    ))
                    .await?;
                self.start_idle_maintenance()
            })
            .await?;
        Ok(())
    }

    pub(super) async fn session(
        &self,
        context: AgentSessionContext,
        operation_control: &ActiveRunControl,
        owner_invocation_id: Option<u64>,
    ) -> AgentResult<CachedSession<P::Session>> {
        let cache_key = SessionCacheKey::from(&context);
        if let Some(cached) = self.inner.sessions.get(&cache_key) {
            if cached.context != context {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Agent Session Context changed for a live Harness handle",
                ));
            }
            return Ok(cached.clone());
        }

        let session_id = context.session_id.clone();
        let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: session_id.clone(),
            operation_id: format!("session_handle_{}", Uuid::new_v4().simple()),
        }));
        let acquisition = async {
            self.start_provider().await?;
            self.inner
                .provider
                .session(
                    context.clone(),
                    AgentOperationControl::from_run_control(&control),
                )
                .await
        };
        let session = match tokio::select! {
            biased;
            () = operation_control.cancellation().requested() => {
                Err(TalosError::new(
                    talos_error::ErrorCode::Cancelled,
                    "Agent Session acquisition was cancelled",
                ))
            }
            result = acquisition => result
        } {
            Ok(session) => Arc::new(session),
            Err(error) => {
                let settlement = control
                    .settle(RunTermination::Cancelled {
                        policy: RUN_CANCELLATION_POLICY,
                    })
                    .await;
                if !cleanup_confirmed(&settlement) {
                    self.retain_session_cleanup(
                        &cache_key,
                        owner_invocation_id,
                        control,
                        &settlement,
                    );
                    return Err(cleanup_error(&settlement));
                }
                return Err(error);
            }
        };
        if !self.inner.accepting.load(Ordering::Acquire)
            || operation_control.cancellation().is_requested()
        {
            self.release_session_handle(
                &cache_key,
                owner_invocation_id,
                session,
                control,
                tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
            )
            .await?;
            return Err(TalosError::new(
                talos_error::ErrorCode::Cancelled,
                "Agent Session acquisition completed after shutdown began",
            ));
        }
        match self.inner.sessions.entry(cache_key.clone()) {
            Entry::Vacant(entry) => {
                let cached = CachedSession {
                    last_turn: tokio::time::Instant::now(),
                    context,
                    session,
                    control,
                };
                entry.insert(cached.clone());
                if !self.inner.accepting.load(Ordering::Acquire) {
                    self.inner.sessions.remove_if(&cache_key, |_, current| {
                        Arc::ptr_eq(&current.session, &cached.session)
                    });
                    self.release_session_handle(
                        &cache_key,
                        owner_invocation_id,
                        cached.session,
                        cached.control,
                        tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
                    )
                    .await?;
                    return Err(TalosError::new(
                        talos_error::ErrorCode::Cancelled,
                        "Agent Session acquisition completed after shutdown began",
                    ));
                }
                return Ok(cached);
            }
            Entry::Occupied(_) => {}
        }
        self.release_session_handle(
            &cache_key,
            owner_invocation_id,
            session,
            control,
            tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
        )
        .await?;
        // A read and the first Turn may both reach a cold native Session.
        // Only the winner owns a connection. Recheck after releasing our
        // unused handle, since shutdown or explicit close can race disposal.
        if self.inner.capabilities.native_sessions
            && self.inner.accepting.load(Ordering::Acquire)
            && !operation_control.cancellation().is_requested()
        {
            if let Some(current) = self.inner.sessions.get(&cache_key) {
                if current.context == context {
                    return Ok(current.clone());
                }
            }
        }
        Err(TalosError::new(
            talos_error::ErrorCode::Conflict,
            "Agent Session handle was acquired concurrently",
        ))
    }

    pub(super) async fn release_session_handle(
        &self,
        cache_key: &SessionCacheKey,
        owner_invocation_id: Option<u64>,
        session: Arc<P::Session>,
        session_control: Arc<ActiveRunControl>,
        deadline: tokio::time::Instant,
    ) -> AgentResult<()> {
        let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: cache_key.session_id.clone(),
            operation_id: format!("session_release_{}", Uuid::new_v4().simple()),
        }));
        let outcome = self
            .execute_session_operation(
                session,
                SessionOperationKind::Close,
                control.clone(),
                deadline,
            )
            .await;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let session_settlement = session_control
            .settle(RunTermination::Cancelled {
                policy: CancellationPolicy { grace: remaining },
            })
            .await;
        if !cleanup_confirmed(&outcome.settlement) {
            self.retain_session_cleanup(
                cache_key,
                owner_invocation_id,
                control,
                &outcome.settlement,
            );
            return Err(cleanup_error(&outcome.settlement));
        }
        if !cleanup_confirmed(&session_settlement) {
            self.retain_session_cleanup(
                cache_key,
                owner_invocation_id,
                session_control,
                &session_settlement,
            );
            return Err(cleanup_error(&session_settlement));
        }
        outcome.result
    }

    /// Retain the existing Session slot when acquisition or disposal cannot confirm cleanup.
    fn retain_session_cleanup(
        &self,
        cache_key: &SessionCacheKey,
        owner_invocation_id: Option<u64>,
        control: Arc<ActiveRunControl>,
        settlement: &talos_run_control::Settlement,
    ) {
        let Some(expected_id) = owner_invocation_id else {
            return;
        };
        if let Entry::Occupied(mut entry) = self.inner.active.entry(cache_key.clone()) {
            if entry.get().invocation_id() != expected_id {
                return;
            }
            let next = match entry.get() {
                ActiveOperation::Reserved { identity, .. } => ActiveOperation::CleanupPending {
                    identity: identity.clone(),
                    invocation_id: expected_id,
                    control,
                    task_count: super::settlement::cleanup_task_count(settlement),
                },
                ActiveOperation::Running(invocation) => ActiveOperation::CleanupPending {
                    identity: invocation.identity.clone(),
                    invocation_id: expected_id,
                    control,
                    task_count: super::settlement::cleanup_task_count(settlement),
                },
                ActiveOperation::Maintenance { .. } => ActiveOperation::MaintenanceCleanupPending {
                    invocation_id: expected_id,
                    control,
                },
                ActiveOperation::CleanupPending { .. }
                | ActiveOperation::MaintenanceCleanupPending { .. } => return,
            };
            entry.insert(next);
            self.inner.active_changed.notify_waiters();
        }
    }

    pub(super) fn has_live_continuation(
        &self,
        context: &AgentSessionContext,
        pending: &AgentContinuationRef,
    ) -> AgentResult<bool> {
        let key = SessionCacheKey::from(context);
        self.inner.sessions.get(&key).map_or(Ok(false), |cached| {
            cached.session.has_live_continuation(pending)
        })
    }

    // The admitted Turn already owns this Session. Drop the cache guard before awaiting cleanup.
    pub(super) async fn cancel_abandoned_waiting(
        &self,
        cache_key: &SessionCacheKey,
        identity: &AgentTurnRef,
        invocation_id: u64,
        continuation: AgentContinuationRef,
    ) -> AgentResult<()> {
        let Some(session) = self
            .inner
            .sessions
            .get(cache_key)
            .map(|entry| entry.session.clone())
        else {
            return Ok(());
        };
        let cleanup = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
            session_id: identity.session_id.clone(),
            operation_id: format!("cancel_waiting_{}", Uuid::new_v4().simple()),
        }));
        let outcome = self
            .execute_session_operation(
                session,
                SessionOperationKind::CancelWaiting(continuation),
                cleanup.clone(),
                tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
            )
            .await;
        if !cleanup_confirmed(&outcome.settlement) {
            self.mark_cleanup_pending(
                cache_key,
                identity,
                invocation_id,
                cleanup,
                &outcome.settlement,
            );
            return Err(cleanup_error(&outcome.settlement));
        }
        if let Err(error) = outcome.result {
            talos_logging::report_error(&error);
        }
        Ok(())
    }

    pub(super) async fn execute_session_operation(
        &self,
        session: Arc<P::Session>,
        kind: SessionOperationKind,
        control: Arc<ActiveRunControl>,
        deadline: tokio::time::Instant,
    ) -> SessionOperationOutcome {
        let provider_control = AgentOperationControl::from_run_control(&control);
        let task = control.tasks().spawn(move |_cancellation| async move {
            let result = match kind {
                SessionOperationKind::Clear => session.clear(provider_control).await,
                SessionOperationKind::Close => session.close(provider_control).await,
                SessionOperationKind::CancelWaiting(continuation) => {
                    session.cancel_waiting(continuation, provider_control).await
                }
            };
            RunTaskCompletion::Confirmed(result)
        });
        let (result, termination) = match task {
            Ok(task) => {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(remaining, task).await {
                    Ok(result) => (
                        match result {
                            Ok(result) => result,
                            Err(error) => Err(TalosError::from_source(
                                talos_error::ErrorCode::InternalError,
                                "Agent Session operation task stopped",
                                error,
                            )),
                        },
                        RunTermination::Completed {
                            timeout: deadline
                                .saturating_duration_since(tokio::time::Instant::now()),
                        },
                    ),
                    Err(_) => (
                        Err(TalosError::new(
                            talos_error::ErrorCode::Timeout,
                            "Agent Session operation timed out",
                        )),
                        RunTermination::Cancelled {
                            policy: CancellationPolicy {
                                grace: deadline
                                    .saturating_duration_since(tokio::time::Instant::now()),
                            },
                        },
                    ),
                }
            }
            Err(error) => (
                Err(spawn_error(error)),
                RunTermination::Completed {
                    timeout: deadline.saturating_duration_since(tokio::time::Instant::now()),
                },
            ),
        };
        let settlement = control.settle(termination).await;
        SessionOperationOutcome { result, settlement }
    }
}

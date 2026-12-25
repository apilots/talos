use std::future::Future;
use std::sync::Arc;

use agent_protocol::{
    AgentContext, AgentHarness, AgentProgressEventReceiver, AgentRunExecution, AgentRunParams,
    AgentRunSettlement, AgentRunSettlementReceiver, AgentSessionContext,
};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{oneshot, watch};

use super::delivery::{next_execution_id, ActiveTimelineStream};
use super::driver::{execution_unavailable, invalid_request};
use super::session_gate::{self, IngressReservation, RunAdmission};
use super::settlement::confirms_cleanup;
use super::{session_instance_key, BoundSession, ExecutionCore, TurnService};
use crate::turns::LocalResourceBinder;

struct PreparedRun {
    harness: Arc<dyn AgentHarness>,
    session: AgentSessionContext,
    identity: talos_types::AgentCaller,
    ownership: Option<talos_run_control::SessionLease>,
    reservation: session_gate::Reservation,
}

impl TurnService {
    #[cfg(test)]
    pub(crate) async fn start(
        &self,
        identity: AgentTurnRef,
        prepare: impl Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_with_hook(identity, prepare, None).await
    }

    pub(crate) async fn start_with_hook(
        &self,
        identity: AgentTurnRef,
        prepare: impl Future<Output = TalosResult<AgentRunParams>>,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_turn_run(
            identity,
            RunAdmission::NewTurn,
            None,
            None,
            before_commit,
            prepare,
        )
        .await
    }

    pub(crate) async fn start_with_admission(
        &self,
        identity: AgentTurnRef,
        admission: RunAdmission,
        prepare: impl Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.start_turn_run(identity, admission, None, None, None, prepare)
            .await
    }

    pub(crate) async fn start_bound(
        &self,
        binding: &Arc<BoundSession>,
        mut params: AgentRunParams,
        bind: LocalResourceBinder,
        before_commit: Option<super::TurnBeforeCommit>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        if params.context.session.session_id != binding.context.session.session_id
            || params.context.turn_id.is_empty()
            || params.intent != agent_protocol::AgentRunIntent::Start
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid bound Session Turn.",
            ));
        }
        params.context = AgentContext {
            turn_id: params.context.turn_id,
            history_cursor: Some(
                self.core
                    .durable_state(&binding.context.session)
                    .await?
                    .history_cursor,
            ),
            ..binding.context.clone()
        };
        params.validate()?;
        let identity = params.context.identity();
        self.start_turn_run(
            identity,
            RunAdmission::NewTurn,
            Some(binding),
            Some(bind),
            before_commit,
            async { Ok(params) },
        )
        .await
    }

    pub(crate) async fn compact(
        &self,
        identity: AgentTurnRef,
        prepare: impl Future<Output = TalosResult<AgentContext>>,
    ) -> TalosResult<TalosResult<()>> {
        self.compact_run(identity, prepare).await
    }

    pub(super) async fn start_turn_run(
        &self,
        identity: AgentTurnRef,
        admission: RunAdmission,
        binding: Option<&Arc<BoundSession>>,
        bind_override: Option<LocalResourceBinder>,
        before_commit: Option<super::TurnBeforeCommit>,
        prepare: impl Future<Output = TalosResult<AgentRunParams>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        self.core.ensure_active()?;
        if self.core.harnesses.is_none() || self.core.execution_store.is_none() {
            return Err(execution_unavailable());
        }
        let ingress = self
            .core
            .session_gate
            .reserve_turn_ingress(&identity, admission)?;
        let token = ingress.token();
        session_gate::with_turn_token(token, async move {
            let mut params = prepare.await?;
            params.validate()?;
            if params.context.turn_id.is_empty()
                || (binding.is_none() && params.session_input.is_some())
            {
                return Err(invalid_request());
            }
            if let Some(binding) = binding {
                if binding.owner.is_some() {
                    return Err(TalosError::authorization_denied());
                }
                self.core.session_gate.ensure_current(binding)?;
                self.core
                    .harness(&session_instance_key(&params.context.session))?;
                self.core
                    .session_gate
                    .check_owner(&params.context.session, None)?;
            } else {
                params.context.session = self
                    .core
                    .validate_local_session(params.context.session, true)?;
            }
            if params.automation_origin.is_some() && binding.is_none() {
                return Err(TalosError::authorization_denied());
            }
            let coordinator = match binding {
                Some(binding) => binding.peer.clone(),
                None => self.core.require_peer_id()?,
            };
            ExecutionCore::validate_coordinator_id(&coordinator)?;

            if let Some(execution) = self.replay_admitted(&params, &coordinator).await? {
                return self
                    .drive_replayed_execution(identity, execution, params.context.session, ingress)
                    .await;
            }
            let run_admission =
                if params.intent == agent_protocol::AgentRunIntent::RespondUserAction {
                    RunAdmission::Continuation
                } else {
                    RunAdmission::NewTurn
                };
            let mut prepared = self
                .prepare_run(&params.context, run_admission, &coordinator)
                .await?;
            if let agent_protocol::AgentRunIntent::Retry {
                retry_of_message_id,
            } = &params.intent
            {
                self.validate_retry_attempt(
                    &params.context.session.session_id,
                    retry_of_message_id,
                )
                .await?;
            }
            let bound = match binding {
                Some(binding) => {
                    self.core.session_gate.ensure_current(binding)?;
                    binding.clone()
                }
                None => self
                    .core
                    .bind_resolved_session(params.context.clone(), &coordinator)?,
            };
            let _before_commit_guard = if let Some(check) = before_commit {
                Some(check(bound.context(), &coordinator).await?)
            } else {
                None
            };
            prepared.reservation.execution = Some(bound);
            let bind = bind_override.unwrap_or_else(|| self.core.default_binder());
            let resource_guard = bind(&prepared.session).await?;
            #[cfg(any(test, feature = "test-support"))]
            let is_queued = params
                .command
                .as_ref()
                .is_some_and(|command| command.idempotency_key.starts_with("queued:"));
            #[allow(unused_mut)]
            let mut execution = prepared.harness.start(params).await?;
            #[cfg(any(test, feature = "test-support"))]
            if !is_queued {
                if let Some(faults) = &self.core.test_faults {
                    faults.apply_start_fault(&mut execution);
                }
            }
            Box::pin(self.commit_and_drive(prepared, execution, resource_guard, ingress)).await
        })
        .await
    }

    pub(super) async fn compact_run(
        &self,
        identity: AgentTurnRef,
        prepare: impl Future<Output = TalosResult<AgentContext>>,
    ) -> TalosResult<TalosResult<()>> {
        self.core.ensure_active()?;
        if self.core.harnesses.is_none() || self.core.execution_store.is_none() {
            return Err(execution_unavailable());
        }
        let ingress = self
            .core
            .session_gate
            .reserve_turn_ingress(&identity, RunAdmission::NewTurn)?;
        let token = ingress.token();
        let completion = session_gate::with_turn_token(token, async move {
            let mut context = prepare.await?;
            if context.turn_id.is_empty() {
                return Err(invalid_request());
            }
            context.session = self.core.validate_local_session(context.session, true)?;
            let coordinator = self.core.require_peer_id()?;
            ExecutionCore::validate_coordinator_id(&coordinator)?;
            let prepared = self
                .prepare_run(&context, RunAdmission::NewTurn, &coordinator)
                .await?;
            let bind = self.core.default_binder();
            let resource_guard = bind(&prepared.session).await?;
            let execution = prepared.harness.compact_session(context).await?;
            let [_started] = execution.admission.events.as_slice() else {
                return Err(TalosError::internal(
                    "Agent compaction admission must contain one TurnStarted event",
                ));
            };
            Box::pin(self.commit_and_drive(prepared, execution, resource_guard, ingress)).await
        })
        .await?;
        let settlement = completion.await.map_err(|error| {
            TalosError::internal_with_source(
                "Agent compaction writer stopped before reporting its result",
                error,
            )
        })??;
        match settlement {
            AgentRunSettlement::Finished { event, result, .. } => match event.payload {
                AgentEventPayload::TurnCompleted(_) | AgentEventPayload::TurnFailed(_) => {
                    Ok(result)
                }
                _ => Err(TalosError::internal(
                    "Agent compaction settled with a nonterminal event",
                )),
            },
            AgentRunSettlement::WaitingForInput { .. } => Err(TalosError::new(
                ErrorCode::ContextCompactionFailed,
                "Agent compaction cannot wait for User input.",
            )),
        }
    }

    async fn prepare_run(
        &self,
        context: &AgentContext,
        admission: RunAdmission,
        coordinator: &str,
    ) -> TalosResult<PreparedRun> {
        self.core.ensure_active()?;
        let ownership = self.core.pin_session(&context.session.session_id)?;
        let identity = context.identity();
        let key = session_instance_key(&context.session);
        let harness = self.core.harness(&key)?;
        if matches!(admission, RunAdmission::Continuation) {
            self.core.session_gate.confirm_orphan_cleanup(
                context.session.provider_kind,
                context.session.bound_agent_id.as_deref(),
                &identity,
                coordinator,
                || !self.core.holds_turn(&identity),
            )?;
        }
        let expected = self
            .core
            .durable_state(&context.session)
            .await?
            .history_cursor;
        let reservation = self.core.session_gate.reserve(
            &context.session,
            &identity,
            coordinator,
            &expected,
            admission,
        )?;
        self.core.ensure_active()?;
        Ok(PreparedRun {
            harness,
            session: context.session.clone(),
            identity: talos_types::AgentCaller {
                provider_kind: context.session.provider_kind,
                bound_agent_id: context.session.bound_agent_id.clone(),
                session_id: identity.session_id,
                turn_id: identity.turn_id,
            },
            ownership,
            reservation,
        })
    }

    async fn commit_and_drive(
        &self,
        prepared: PreparedRun,
        execution: AgentRunExecution,
        resource_guard: Box<dyn Send>,
        mut ingress: IngressReservation,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let PreparedRun {
            harness,
            session,
            identity: caller,
            ownership,
            mut reservation,
        } = prepared;
        let identity = caller.turn_ref();
        let AgentRunExecution {
            admission,
            events,
            settlement,
        } = execution;
        let admitted_through = admission
            .events
            .last()
            .filter(|event| event.identity == identity)
            .ok_or_else(|| {
                TalosError::internal("Execution admission does not match the requested Turn.")
            })?
            .sequence;

        self.core.ensure_active()?;
        reservation.consuming(&identity)?;
        if let Some(ownership) = &ownership {
            ownership.retain_turn(&identity.turn_id);
        }

        let consumed = tokio::select! {
            biased;
            _ = self.core.stopped.cancelled() => None,
            result = admission.permit.consume() => Some(result),
        };
        match consumed {
            Some(Ok(())) => {
                ingress.release_if_handed_off();
            }
            Some(Err(error)) => {
                match harness.read_session_execution_state(session.clone()).await {
                    Ok(None) if error.is_code(ErrorCode::SessionBudgetExceeded) => {
                        reservation.rollback();
                        self.core.release_turn(&identity);
                    }
                    Ok(Some(state))
                        if state.active_turn.is_none()
                            && state.history_cursor.completed_turn_id.as_deref()
                                != Some(identity.turn_id.as_str()) =>
                    {
                        drop(reservation);
                        self.core.release_turn(&identity);
                        if let Err(cleanup) = self.core.session_gate.reconcile_unadmitted(
                            &session,
                            &identity,
                            state.history_cursor,
                        ) {
                            talos_logging::report_error(&cleanup);
                        }
                    }
                    _ => {}
                }
                return Err(error);
            }
            None => {
                drop(events);
                let _resources = (ownership, resource_guard, reservation);
                self.finish_disconnected(&harness, &session, &identity, settlement.recv())
                    .await;
                return Err(execution_unavailable());
            }
        }

        if let Err(error) = self
            .deliver_progress_events(&session, &identity, admitted_through)
            .await
        {
            self.report_warning(&identity, error).await;
        }
        Ok(self.spawn_drive_task(
            admitted_through,
            identity,
            session,
            harness,
            events,
            settlement,
            Some((ownership, resource_guard, reservation)),
            None,
        ))
    }

    async fn drive_replayed_execution(
        &self,
        identity: AgentTurnRef,
        execution: AgentRunExecution,
        session: AgentSessionContext,
        ingress: IngressReservation,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        let AgentRunExecution {
            admission,
            events,
            settlement,
        } = execution;
        let admitted_through = admission
            .events
            .last()
            .filter(|event| event.identity == identity)
            .ok_or_else(|| {
                TalosError::internal("Execution admission does not match the requested Turn.")
            })?
            .sequence;
        admission.permit.consume().await?;
        if let Err(error) = self
            .deliver_progress_events(&session, &identity, admitted_through)
            .await
        {
            self.report_warning(&identity, error).await;
        }
        let harness = self.core.harness(&session_instance_key(&session))?;
        Ok(self.spawn_drive_task(
            admitted_through,
            identity,
            session,
            harness,
            events,
            settlement,
            None,
            Some(ingress),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_drive_task(
        &self,
        admitted_through: u64,
        identity: AgentTurnRef,
        session: AgentSessionContext,
        harness: Arc<dyn AgentHarness>,
        events: AgentProgressEventReceiver,
        settlement: AgentRunSettlementReceiver,
        owned: Option<(
            Option<talos_run_control::SessionLease>,
            Box<dyn Send>,
            session_gate::Reservation,
        )>,
        ingress: Option<IngressReservation>,
    ) -> oneshot::Receiver<TalosResult<AgentRunSettlement>> {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (terminal_commit_tx, _terminal_commit_rx) = watch::channel(false);
        let active = ActiveTimelineStream {
            execution_id: next_execution_id(),
            admitted_through,
            identity: identity.clone(),
            session: session.clone(),
            terminal_commit_tx,
        };
        self.delivery.register_stream(active.clone());
        let turns = self.clone();
        let task_active = active.clone();
        let cleanup_session = session.clone();
        let cleanup_identity = identity.clone();
        let cleanup_state =
            std::sync::Arc::new(std::sync::Mutex::new(Some((owned, ingress, harness))));
        let task_cleanup = cleanup_state.clone();
        let task = tokio::spawn(async move {
            turns
                .drive(
                    task_active,
                    events,
                    settlement,
                    &cleanup_session,
                    &cleanup_identity,
                    task_cleanup,
                )
                .await
        });
        let task = tokio_util::task::AbortOnDropHandle::new(task);
        let turns = self.clone();
        self.delivery.spawn(async move {
            let result = match task.await {
                Ok(result) => result,
                Err(source) => {
                    let error = TalosError::internal_with_source(
                        "The Agent execution task stopped unexpectedly.",
                        source,
                    );
                    turns.recover_failed_execution(&active, &error).await
                }
            };
            if let Ok(settlement) = &result {
                if confirms_cleanup(settlement) {
                    turns
                        .release_cleanup_state(&cleanup_state, &identity, settlement)
                        .await;
                }
            }
            if matches!(&result, Ok(AgentRunSettlement::Finished { .. })) {
                active.terminal_commit_tx.send_replace(true);
            }
            turns.delivery.remove_stream(&active);
            if let Some((mut remaining_owned, remaining_ingress, _)) =
                cleanup_state.lock().expect("cleanup state lock").take()
            {
                let _ = remaining_owned.take();
                drop(remaining_ingress);
            }
            if let Err(result) = completion_tx.send(result) {
                match result {
                    Err(error)
                    | Ok(AgentRunSettlement::Finished {
                        result: Err(error), ..
                    }) => talos_logging::report_error(&error),
                    Ok(_) => {}
                }
            }
        });
        completion_rx
    }

    async fn replay_admitted(
        &self,
        params: &AgentRunParams,
        coordinator: &str,
    ) -> TalosResult<Option<AgentRunExecution>> {
        let marker = self.core.session_gate.read(&params.context.session)?;
        if marker.active_turn.is_none() && marker.history_cursor.completed_turn_id.is_some() {
            return self
                .core
                .harness(&session_instance_key(&params.context.session))?
                .replay_admitted_run(params.clone())
                .await;
        }
        if marker.active_turn.as_ref() != Some(&params.context.identity())
            || marker.coordinator_id.as_deref() != Some(coordinator)
        {
            return Ok(None);
        }
        let harness = self
            .core
            .harness(&session_instance_key(&params.context.session))?;
        let state = harness
            .read_session_execution_state(params.context.session.clone())
            .await?;
        if !state
            .is_some_and(|state| state.active_turn.as_ref() == Some(&params.context.identity()))
        {
            return Ok(None);
        }
        harness.replay_admitted_run(params.clone()).await
    }

    /// The Session reservation fences other admissions and generation changes.
    /// Rejection drops the unconsumed reservation before any Provider is started.
    async fn validate_retry_attempt(&self, session_id: &str, message_id: &str) -> TalosResult<()> {
        let store = self.core.execution_store.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Execution history is unavailable.",
            )
        })?;
        if store.active_turn_state(session_id).await?.is_some() {
            return Err(TalosError::new(
                ErrorCode::ActiveTurnRunning,
                "The original turn is still active; reconnect to the existing event stream instead.",
            ));
        }
        match store
            .terminal_by_initial_message(session_id, message_id)
            .await?
            .map(|event| event.payload)
        {
            Some(AgentEventPayload::TurnFailed(_)) => Ok(()),
            Some(AgentEventPayload::TurnCompleted(_)) => Err(TalosError::new(
                ErrorCode::RetrySourceCompleted,
                "The original turn has already completed; refresh session history instead.",
            )),
            None => Err(TalosError::new(
                ErrorCode::RetrySourceMismatch,
                "retry_of_message_id does not identify the initial message of a terminal turn.",
            )),
            Some(_) => Err(TalosError::internal("Expected a terminal Agent event.")),
        }
    }
}

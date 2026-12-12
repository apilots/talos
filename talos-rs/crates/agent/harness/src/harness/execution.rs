use std::sync::Arc;

use talos_agent_api::{AgentEventPayload, AgentInterruptOutcome, AgentTurnStarted};
use talos_error::TalosError;
use talos_run_control::{
    ActiveRunControl, CancellationMode, RunTaskCompletion, RunTermination, SettlementKind,
};
use tokio::sync::{oneshot, watch};

use super::settlement::{
    cleanup_confirmed, cleanup_error, interrupt_outcome, settle_failure,
    settle_provider_completion, spawn_error,
};
use super::{
    ActiveInvocation, ActiveOperation, Harness, RUN_CANCELLATION_POLICY, RUN_COMPLETION_TIMEOUT,
};
use crate::{
    event_sink::AgentEventPipeline, AgentAdmission, AgentAdmissionPermit, AgentEventSink,
    AgentInterruptParams, AgentOperationControl, AgentProgressEventReceiver, AgentProvider,
    AgentResult, AgentRunExecution, AgentRunParams, AgentRunSettlement, AgentRunSettlementReceiver,
    AgentSession, SessionTurnInputReceiver, SessionTurnParams,
};

struct AdmittedInvocation {
    params: AgentRunParams,
    continuation: Option<talos_agent_api::AgentContinuationRef>,
    control: Arc<ActiveRunControl>,
    pipeline: AgentEventPipeline,
    provider_sink: AgentEventSink,
    start_rx: oneshot::Receiver<()>,
    settlement_tx: oneshot::Sender<AgentResult<AgentRunSettlement>>,
}

impl<P> Harness<P>
where
    P: AgentProvider,
{
    fn has_live_continuation(
        &self,
        session_id: &str,
        pending: &talos_agent_api::AgentContinuationRef,
    ) -> AgentResult<bool> {
        self.inner
            .sessions
            .get(session_id)
            .map_or(Ok(false), |cached| {
                cached.session.has_live_continuation(pending)
            })
    }

    /// Admit one logical Turn and return its paused execution delivery.
    pub async fn start(&self, mut params: AgentRunParams) -> AgentResult<AgentRunExecution> {
        params.validate()?;
        self.validate_agent_id(&params.context.session.agent_id)?;
        if let Some(events) = self.admitted_run(&params).await? {
            return self.replay(params.context.session, events).await;
        }
        let command = agent_protocol::AgentExecutionCommand::Run {
            params: Box::new(params.clone()),
        };
        params.context.history_cursor = Some(
            self.inner
                .execution_store
                .execution_state(&params.context.session)
                .await?
                .map(|state| state.history_cursor)
                .unwrap_or_default(),
        );
        let restored =
            super::recording::waiting_run_state(&self.inner.execution_store, &params).await?;
        let (checkpoint, continuation) = match restored {
            Some(state) => (Some(state.checkpoint), Some(state.continuation)),
            None => (None, None),
        };
        if let Some(pending) = &continuation {
            self.require_capability(
                self.inner.capabilities.durable_continuation
                    || self.has_live_continuation(&params.context.session.session_id, pending)?,
                "durableContinuation",
            )?;
        }
        self.validate_content_capabilities(&params.input)?;
        let identity = params.context.identity();
        let control = Arc::new(ActiveRunControl::new(identity.clone()));
        self.reserve(&identity, control.clone())?;

        let fresh = checkpoint.is_none();
        let pipeline_result = match checkpoint {
            Some(checkpoint) => AgentEventPipeline::resumed(identity.clone(), checkpoint),
            None => Ok(AgentEventPipeline::fresh(identity.clone())),
        };
        let (pipeline, provider_sink, progress) = match pipeline_result {
            Ok(pipeline) => pipeline,
            Err(error) => {
                self.remove_exact(&identity);
                return Err(error);
            }
        };
        let mut admission_events = Vec::new();
        if fresh {
            match pipeline
                .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
                .await
            {
                Ok(event) => admission_events.push(event),
                Err(error) => {
                    self.remove_exact(&identity);
                    return Err(error);
                }
            }
        }
        match pipeline.record_user_message(params.input.clone()).await {
            Ok(events) => admission_events.extend(events),
            Err(error) => {
                self.remove_exact(&identity);
                return Err(error);
            }
        }

        let (start_tx, start_rx) = oneshot::channel();
        let admission_harness = self.clone();
        let admission_pipeline = pipeline.clone();
        let admission_control = control.clone();
        let admission_context = params.context.clone();
        let persisted_events = admission_events.clone();
        let permit = AgentAdmissionPermit::new(async move {
            admission_harness
                .admit_execution(
                    &admission_pipeline,
                    &admission_control,
                    Some(admission_context.clone()),
                    &admission_context.session,
                    &command,
                    persisted_events,
                )
                .await?;
            start_tx.send(()).map_err(|_| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "admitted Agent run is no longer active",
                )
            })
        });
        let (settlement_tx, settlement_rx) = oneshot::channel();
        let harness = self.clone();
        let task = tokio::spawn(async move {
            harness
                .drive_invocation(AdmittedInvocation {
                    params,
                    continuation,
                    control,
                    pipeline,
                    provider_sink,
                    start_rx,
                    settlement_tx,
                })
                .await;
        });
        drop(task);

        Ok(AgentRunExecution {
            admission: AgentAdmission {
                events: admission_events,
                permit,
            },
            events: AgentProgressEventReceiver::new(progress),
            settlement: AgentRunSettlementReceiver::new(settlement_rx),
        })
    }

    /// Cancel one exact live Turn and report cleanup confirmation.
    pub async fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentResult<AgentInterruptOutcome> {
        let _admission = self.inner.admission_gate.lock().await;
        self.validate_agent_id(&params.agent_id)?;
        let identity = params.identity;
        if !self.inner.active.contains_key(&identity.session_id) {
            if let Some(session) = self
                .inner
                .execution_store
                .session_scope(&identity.session_id)
                .await?
            {
                self.validate_agent_id(&session.agent_id)?;
                if let Some((
                    event,
                    agent_protocol::AgentExecutionSettlement::WaitingForInput { .. },
                )) = self.inner.execution_store.settlement(&identity).await?
                {
                    let continuation = self
                        .inner
                        .execution_store
                        .waiting_continuation(&session, &identity, event.sequence)
                        .await?;
                    if self.has_live_continuation(&identity.session_id, &continuation)? {
                        self.run_session_operation(
                            session.clone(),
                            super::SessionOperationKind::CancelWaiting(continuation),
                        )
                        .await?;
                    }
                    let checkpoint = self
                        .inner
                        .execution_store
                        .checkpoint(&identity)
                        .await?
                        .ok_or_else(|| {
                            TalosError::internal("Agent waiting checkpoint is missing")
                        })?;
                    let (pipeline, _, _) =
                        AgentEventPipeline::resumed(identity.clone(), checkpoint)?;
                    pipeline
                        .restore_journal(self.inner.execution_store.clone(), session)
                        .await;
                    // Live Provider work is stopped before committing local continuation cancellation.
                    settle_failure(
                        &pipeline,
                        TalosError::new(
                            talos_error::ErrorCode::Cancelled,
                            "Agent Turn was cancelled.",
                        ),
                    )
                    .await?;
                    return Ok(AgentInterruptOutcome::Cancelled);
                }
            }
        }
        let operation = self.inner.active.get(&identity.session_id).ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("active Agent turn `{}` was not found", identity.turn_id),
            )
        })?;
        let (active_identity, control, cleanup_pending) = match operation.value() {
            ActiveOperation::Reserved { identity, control } => {
                (identity.clone(), control.clone(), None)
            }
            ActiveOperation::Running(invocation) => (
                invocation.identity.clone(),
                invocation.control.clone(),
                None,
            ),
            ActiveOperation::CleanupPending {
                identity,
                control,
                task_count,
            } => (identity.clone(), control.clone(), Some(*task_count)),
            ActiveOperation::Maintenance { .. }
            | ActiveOperation::MaintenanceCleanupPending { .. } => {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Agent interrupt does not target a live Turn",
                ));
            }
        };
        drop(operation);
        if active_identity != identity {
            return Err(TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                format!("active Agent turn `{}` was not found", identity.turn_id),
            ));
        }
        if let Some(task_count) = cleanup_pending {
            return Ok(AgentInterruptOutcome::CleanupUnconfirmed { task_count });
        }
        let settlement = control
            .settle(RunTermination::Cancelled {
                policy: RUN_CANCELLATION_POLICY,
            })
            .await;
        Ok(interrupt_outcome(&settlement))
    }

    async fn drive_invocation(self, invocation: AdmittedInvocation) {
        let AdmittedInvocation {
            params,
            continuation,
            control,
            pipeline,
            provider_sink,
            start_rx,
            settlement_tx,
        } = invocation;
        let identity = params.context.identity();
        tokio::select! {
            biased;
            () = control.cancellation().requested() => {
                let result = settle_failure(&pipeline, TalosError::new(
                    talos_error::ErrorCode::Cancelled,
                    "Agent run was cancelled before Provider start",
                )).await;
                let _ = settlement_tx.send(result);
                self.remove_exact(&identity);
                return;
            }
            start = start_rx => {
                if start.is_err() {
                    let result = settle_failure(&pipeline, TalosError::new(talos_error::ErrorCode::ResourceNotFound,
                        "Agent run start permit was dropped before execution",
                    )).await;
                    let _ = settlement_tx.send(result);
                    self.remove_exact(&identity);
                    return;
                }
            }
        }

        let (input_sender, input_receiver) = SessionTurnInputReceiver::channel();
        let (input_failure, mut input_failure_rx) = watch::channel(None);
        let invocation = ActiveInvocation {
            identity: identity.clone(),
            control: control.clone(),
            input: input_sender,
            pipeline: pipeline.clone(),
            input_failure,
        };
        if let Err(error) = self.activate(invocation) {
            let result = settle_failure(&pipeline, error).await;
            let _ = settlement_tx.send(result);
            self.remove_exact(&identity);
            return;
        }

        let session_context = params.context.session.clone();
        let session = match self.session(session_context.clone(), &control).await {
            Ok(session) => session.session,
            Err(error) => {
                let result = if error.is_code(talos_error::ErrorCode::RunCleanupUnconfirmed) {
                    Err(error)
                } else {
                    settle_failure(&pipeline, error).await
                };
                let _ = settlement_tx.send(result);
                self.remove_exact(&identity);
                return;
            }
        };
        let turn = SessionTurnParams {
            context: params.context,
            initial_input: params.input,
            continuation,
            input: input_receiver,
            events: provider_sink,
            control: AgentOperationControl::from_run_control(&control),
        };
        let provider_task = match control.tasks().spawn(move |_cancellation| async move {
            RunTaskCompletion::Confirmed(session.turn(turn).await)
        }) {
            Ok(task) => task,
            Err(error) => {
                let result = settle_failure(&pipeline, spawn_error(error)).await;
                let _ = settlement_tx.send(result);
                self.remove_exact(&identity);
                return;
            }
        };
        tokio::pin!(provider_task);
        let mut failure_before_cancellation = None;
        let (provider_result, lifecycle) = tokio::select! {
            biased;
            changed = input_failure_rx.changed() => {
                let input_error = changed
                    .ok()
                    .and_then(|()| input_failure_rx.borrow().clone());
                if input_error.is_some() {
                    if !control.cancellation().is_requested() {
                        failure_before_cancellation = input_error;
                    }
                    let lifecycle = control
                        .settle(RunTermination::Cancelled {
                            policy: RUN_CANCELLATION_POLICY,
                        })
                        .await;
                    (provider_task.await, lifecycle)
                } else {
                    let provider_result = provider_task.await;
                    let lifecycle = control
                        .settle(RunTermination::Completed {
                            timeout: RUN_COMPLETION_TIMEOUT,
                        })
                        .await;
                    (provider_result, lifecycle)
                }
            }
            provider_result = &mut provider_task => {
                let lifecycle = control
                    .settle(RunTermination::Completed {
                        timeout: RUN_COMPLETION_TIMEOUT,
                    })
                    .await;
                (provider_result, lifecycle)
            }
        };
        pipeline.wait_until_unreserved().await;
        let input_error = input_failure_rx.borrow().clone();
        if !cleanup_confirmed(&lifecycle) {
            match provider_result {
                Ok(Err(error)) => talos_logging::report_error(&error),
                Err(error) => {
                    talos_logging::report_error(&talos_error::TalosError::internal_with_source(
                        "Agent Provider task stopped before cleanup confirmation",
                        error,
                    ))
                }
                Ok(Ok(_)) => {}
            }
            self.mark_cleanup_pending(&identity, control, &lifecycle);
            let _ = settlement_tx.send(Err(cleanup_error(&lifecycle)));
            return;
        }

        let result = if let Some(error) = failure_before_cancellation {
            settle_failure(&pipeline, error).await
        } else if matches!(
            lifecycle.kind,
            SettlementKind::Cancelled(CancellationMode::Cooperative)
                | SettlementKind::Cancelled(CancellationMode::Forced)
        ) {
            settle_failure(
                &pipeline,
                TalosError::new(
                    talos_error::ErrorCode::Cancelled,
                    "Agent run was interrupted",
                ),
            )
            .await
        } else if let Some(error) = input_error {
            settle_failure(&pipeline, error).await
        } else {
            match provider_result {
                Ok(Ok(completion)) => match self.validate_turn_result_capabilities(&completion) {
                    Ok(()) => {
                        settle_provider_completion(
                            &pipeline,
                            completion,
                            &self.inner.execution_store,
                            &session_context,
                        )
                        .await
                    }
                    Err(error) => settle_failure(&pipeline, error).await,
                },
                Ok(Err(error)) => settle_failure(&pipeline, error).await,
                Err(error) => {
                    settle_failure(
                        &pipeline,
                        TalosError::from_source(
                            talos_error::ErrorCode::InternalError,
                            "Agent Provider task stopped",
                            error,
                        ),
                    )
                    .await
                }
            }
        };
        let _ = settlement_tx.send(result);
        self.remove_exact(&identity);
    }
}

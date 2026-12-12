use std::sync::Arc;

use agent_protocol::{AgentContext, AgentExecutionCommand, AgentRunCheckpoint};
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
    AgentSession, SessionTurnInputReceiver, SessionTurnParams, SessionTurnResult,
};

pub(super) struct PausedExecution {
    pub(super) control: Arc<ActiveRunControl>,
    pub(super) pipeline: AgentEventPipeline,
    pub(super) provider_sink: AgentEventSink,
    pub(super) start_rx: oneshot::Receiver<()>,
    pub(super) settlement_tx: oneshot::Sender<AgentResult<AgentRunSettlement>>,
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
        let command = AgentExecutionCommand::Run {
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
        let control = Arc::new(ActiveRunControl::new(params.context.identity()));
        let (paused, execution) = self
            .pause_execution(&params.context, command, control, checkpoint)
            .await?;
        tokio::spawn(self.clone().drive_invocation(paused, params, continuation));
        Ok(execution)
    }

    /// Runs and compactions both release the Provider only after the journal
    /// commits the original command. The Run observer sees the local history cursor.
    pub(super) async fn pause_execution(
        &self,
        context: &AgentContext,
        command: AgentExecutionCommand,
        control: Arc<ActiveRunControl>,
        checkpoint: Option<AgentRunCheckpoint>,
    ) -> AgentResult<(PausedExecution, AgentRunExecution)> {
        let identity = context.identity();
        self.reserve(&identity, control.clone())?;
        let (pipeline, provider_sink, progress, events) = async {
            let fresh = checkpoint.is_none();
            let (pipeline, sink, progress) = match checkpoint {
                Some(checkpoint) => AgentEventPipeline::resumed(identity.clone(), checkpoint)?,
                None => AgentEventPipeline::fresh(identity.clone()),
            };
            let mut events = Vec::new();
            if fresh {
                events.push(
                    pipeline
                        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
                        .await?,
                );
            }
            if let AgentExecutionCommand::Run { params } = &command {
                events.extend(pipeline.record_user_message(params.input.clone()).await?);
            }
            AgentResult::Ok((pipeline, sink, progress, events))
        }
        .await
        .inspect_err(|_| self.remove_exact(&identity))?;

        let (start_tx, start_rx) = oneshot::channel();
        let (settlement_tx, settlement_rx) = oneshot::channel();
        let paused = PausedExecution {
            control: control.clone(),
            pipeline: pipeline.clone(),
            provider_sink,
            start_rx,
            settlement_tx,
        };
        let harness = self.clone();
        let session = context.session.clone();
        let observer_context =
            matches!(command, AgentExecutionCommand::Run { .. }).then(|| context.clone());
        let persisted = events.clone();
        let permit = AgentAdmissionPermit::new(async move {
            harness
                .admit_execution(
                    &pipeline,
                    &control,
                    observer_context,
                    &session,
                    &command,
                    persisted,
                )
                .await?;
            start_tx.send(()).map_err(|_| {
                let message = match command {
                    AgentExecutionCommand::Compaction { .. } => {
                        "admitted Agent compaction is no longer active"
                    }
                    _ => "admitted Agent run is no longer active",
                };
                TalosError::new(talos_error::ErrorCode::ResourceNotFound, message)
            })
        });
        Ok((
            paused,
            AgentRunExecution {
                admission: AgentAdmission { events, permit },
                events: AgentProgressEventReceiver::new(progress),
                settlement: AgentRunSettlementReceiver::new(settlement_rx),
            },
        ))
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

    async fn drive_invocation(
        self,
        paused: PausedExecution,
        params: AgentRunParams,
        continuation: Option<talos_agent_api::AgentContinuationRef>,
    ) {
        let PausedExecution {
            control,
            pipeline,
            provider_sink,
            start_rx,
            settlement_tx,
        } = paused;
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
        let turn_session = session.clone();
        let provider_task = match control.tasks().spawn(move |_cancellation| async move {
            RunTaskCompletion::Confirmed(turn_session.turn(turn).await)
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

        let failure = failure_before_cancellation
            .or_else(|| {
                matches!(
                    lifecycle.kind,
                    SettlementKind::Cancelled(CancellationMode::Cooperative)
                        | SettlementKind::Cancelled(CancellationMode::Forced)
                )
                .then(|| {
                    TalosError::new(
                        talos_error::ErrorCode::Cancelled,
                        "Agent run was interrupted",
                    )
                })
            })
            .or(input_error);
        let completion = match provider_result {
            Ok(completion) => completion,
            Err(error) => Err(TalosError::from_source(
                talos_error::ErrorCode::InternalError,
                "Agent Provider task stopped",
                error,
            )),
        };
        let failure = failure.or_else(|| {
            completion
                .as_ref()
                .ok()
                .and_then(|value| self.validate_turn_result_capabilities(value).err())
        });
        let result = match (failure, completion) {
            (None, Ok(completion)) => {
                settle_provider_completion(
                    &pipeline,
                    completion,
                    &self.inner.execution_store,
                    &session_context,
                )
                .await
            }
            // The Provider may have handed off a live approval just as the
            // Turn was interrupted or a concurrent input delivery failed.
            (Some(error), Ok(SessionTurnResult::WaitingForInput { continuation, .. })) => {
                let cleanup = Arc::new(ActiveRunControl::new(
                    talos_run_control::RunControlScope::SessionOperation {
                        session_id: identity.session_id.clone(),
                        operation_id: format!("cancel_waiting_{}", uuid::Uuid::new_v4().simple()),
                    },
                ));
                let outcome = self
                    .execute_session_operation(
                        session,
                        super::SessionOperationKind::CancelWaiting(continuation),
                        cleanup.clone(),
                        tokio::time::Instant::now() + RUN_COMPLETION_TIMEOUT,
                    )
                    .await;
                if !cleanup_confirmed(&outcome.settlement) {
                    self.mark_cleanup_pending(&identity, cleanup, &outcome.settlement);
                    let _ = settlement_tx.send(Err(cleanup_error(&outcome.settlement)));
                    return;
                }
                if let Err(cancel_error) = outcome.result {
                    talos_logging::report_error(&cancel_error);
                }
                settle_failure(&pipeline, error).await
            }
            (Some(error), _) | (None, Err(error)) => settle_failure(&pipeline, error).await,
        };
        let _ = settlement_tx.send(result);
        self.remove_exact(&identity);
    }
}

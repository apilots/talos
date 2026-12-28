use std::sync::Arc;

use agent_protocol::{AgentContext, AgentExecutionCommand, AgentRunCheckpoint};
use talos_agent_api::{
    AgentContinuationRef, AgentEventPayload, AgentInterruptOutcome, AgentTurnRef, AgentTurnStarted,
};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::{
    ActiveRunControl, CancellationMode, RunTaskCompletion, RunTermination, SettlementKind,
};
use tokio::sync::{oneshot, watch};

use super::settlement::{
    cleanup_confirmed, cleanup_error, interrupt_outcome, settle_completed, settle_failure,
    settle_waiting, spawn_error, TerminalObserver,
};
use super::{
    ActiveInvocation, ActiveOperation, DefaultAgentHarness, SessionCacheKey,
    RUN_CANCELLATION_POLICY, RUN_COMPLETION_TIMEOUT,
};
use talos_agent::{
    AgentAdmission, AgentAdmissionPermit, AgentEventPipeline, AgentEventSink, AgentInterruptParams,
    AgentOperationControl, AgentProgressEventReceiver, AgentProvider, AgentResult,
    AgentRunExecution, AgentRunParams, AgentRunSettlement, AgentRunSettlementReceiver,
    AgentSession, SessionTurnInputReceiver, SessionTurnParams, SessionTurnResult,
};

fn continuity_text(input: &talos_agent_api::AgentMessage) -> String {
    use talos_agent_api::{AgentMessageBlockContent, AgentUserContent};

    input
        .blocks
        .iter()
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) struct PausedExecution {
    pub(super) invocation_id: u64,
    pub(super) control: Arc<ActiveRunControl>,
    pub(super) pipeline: AgentEventPipeline,
    pub(super) provider_sink: AgentEventSink,
    pub(super) start_rx: oneshot::Receiver<()>,
    pub(super) settlement_tx: oneshot::Sender<AgentResult<AgentRunSettlement>>,
}

struct ReservedInvocationGuard<P: AgentProvider> {
    harness: DefaultAgentHarness<P>,
    cache_key: SessionCacheKey,
    identity: AgentTurnRef,
    invocation_id: u64,
    armed: bool,
}

impl<P: AgentProvider> ReservedInvocationGuard<P> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl<P: AgentProvider> Drop for ReservedInvocationGuard<P> {
    fn drop(&mut self) {
        if self.armed {
            self.harness
                .remove_exact(&self.cache_key, &self.identity, self.invocation_id);
        }
    }
}

impl PausedExecution {
    pub(super) async fn wait_for_start(&mut self) -> AgentResult<()> {
        // A committed reply owns the previous waiting action even if
        // cancellation arrives before this task polls its start permit.
        tokio::select! {
            biased;
            () = self.control.cancellation().requested() => {
                // Admission publishes the permit under the same gate as interrupt.
                self.start_rx.try_recv().map_err(|_| cancelled_before_start())
            }
            start = &mut self.start_rx => start.map_err(|_| TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent start permit was dropped before execution",
            )),
        }
    }
}

pub(super) fn cancelled_before_start() -> TalosError {
    TalosError::new(
        ErrorCode::Cancelled,
        "Agent execution was cancelled before Provider start",
    )
}

impl<P> DefaultAgentHarness<P>
where
    P: AgentProvider,
{
    /// Admit one logical Turn and return its paused execution delivery.
    pub async fn start(&self, mut params: AgentRunParams) -> AgentResult<AgentRunExecution> {
        params.validate()?;
        self.validate_session_context(&params.context.session)?;
        if let Some(events) =
            crate::admission::admitted_run(&self.inner.execution_store, &params).await?
        {
            return crate::admission::replay_admitted_events(
                self.inner.execution_store.clone(),
                params.context.session,
                events,
            )
            .await;
        }
        let command = AgentExecutionCommand::Run {
            params: Box::new(params.clone()),
        };
        // Keep inherited permissions out of the journaled command and replay identity.
        if self.inner.capabilities.native_sessions && params.context.permission_mode.is_none() {
            params.context.permission_mode = self
                .provider_defaults()
                .and_then(|defaults| defaults.permission_mode.as_ref().map(Into::into));
        }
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
                    || self.has_live_continuation(&params.context.session, pending)?,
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
        let cache_key = SessionCacheKey::from(&context.session);
        let invocation_id = self.reserve(&cache_key, &identity, control.clone())?;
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
        .inspect_err(|_| self.remove_exact(&cache_key, &identity, invocation_id))?;

        let (start_tx, start_rx) = oneshot::channel();
        let (settlement_tx, settlement_rx) = oneshot::channel();
        let paused = PausedExecution {
            invocation_id,
            control: control.clone(),
            pipeline: pipeline.clone(),
            provider_sink,
            start_rx,
            settlement_tx,
        };
        let harness = self.clone();
        let session = context.session.clone();
        let persisted = events.clone();
        let mut release_guard = ReservedInvocationGuard {
            harness: self.clone(),
            cache_key,
            identity,
            invocation_id,
            armed: true,
        };
        let permit = AgentAdmissionPermit::new(async move {
            let _gate = harness.inner.admission_gate.lock().await;
            harness
                .admit_execution(
                    &pipeline,
                    &control,
                    invocation_id,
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
                TalosError::new(ErrorCode::ResourceNotFound, message)
            })?;
            release_guard.disarm();
            Ok(())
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
        self.validate_session_binding(params.provider_kind, params.bound_agent_id.as_deref())?;
        let identity = params.identity;
        let matching = self
            .inner
            .active
            .iter()
            .filter_map(|entry| match entry.value() {
                ActiveOperation::Reserved {
                    identity: active_identity,
                    control,
                    ..
                } if *active_identity == identity => Some((control.clone(), None)),
                ActiveOperation::Running(invocation) if invocation.identity == identity => {
                    Some((invocation.control.clone(), None))
                }
                ActiveOperation::CleanupPending {
                    identity: active_identity,
                    control,
                    task_count,
                    ..
                } if *active_identity == identity => Some((control.clone(), Some(*task_count))),
                _ => None,
            })
            .collect::<Vec<_>>();
        if matching.len() > 1 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("active Agent turn `{}` is ambiguous", identity.turn_id),
            ));
        }
        if matching.is_empty() {
            if let Some(session) = self
                .inner
                .execution_store
                .session_scope(&identity.session_id)
                .await?
            {
                self.validate_session_context(&session)?;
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
                    self.inner
                        .execution_store
                        .request_cancellation(&identity)
                        .await?;
                    if self.has_live_continuation(&session, &continuation)? {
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
                        .restore_journal(
                            super::event_journal(self.inner.execution_store.clone()),
                            session,
                        )
                        .await;
                    // Live Provider work is stopped before committing local continuation cancellation.
                    settle_failure(
                        &pipeline,
                        TalosError::new(ErrorCode::Cancelled, "Agent Turn was cancelled."),
                        None,
                    )
                    .await?;
                    return Ok(AgentInterruptOutcome::Cancelled);
                }
            }
            let message = if self.inner.active.iter().any(|entry| {
                entry.key().session_id == identity.session_id
                    && matches!(
                        entry.value(),
                        ActiveOperation::Maintenance { .. }
                            | ActiveOperation::MaintenanceCleanupPending { .. }
                    )
            }) {
                "Agent interrupt does not target a live Turn".to_owned()
            } else {
                format!("active Agent turn `{}` was not found", identity.turn_id)
            };
            return Err(TalosError::new(ErrorCode::ResourceNotFound, message));
        }
        let (control, cleanup_pending) = matching.into_iter().next().expect("single match");
        if let Some(task_count) = cleanup_pending {
            return Ok(AgentInterruptOutcome::CleanupUnconfirmed { task_count });
        }
        self.inner
            .execution_store
            .request_cancellation(&identity)
            .await?;
        let settlement = control
            .settle(RunTermination::Cancelled {
                policy: RUN_CANCELLATION_POLICY,
            })
            .await;
        Ok(interrupt_outcome(&settlement))
    }

    async fn drive_invocation(
        self,
        mut paused: PausedExecution,
        params: AgentRunParams,
        continuation: Option<AgentContinuationRef>,
    ) {
        let identity = params.context.identity();
        let observer_context = params.context.clone();
        let observer = self
            .inner
            .services
            .terminal_observer
            .as_ref()
            .map(|observer| (&observer_context, observer));
        let session_context = params.context.session.clone();
        let cache_key = SessionCacheKey::from(&session_context);
        let invocation_id = paused.invocation_id;
        if let Err(error) = paused.wait_for_start().await {
            // No admission: the original waiting action still belongs to its caller.
            let result = settle_failure(&paused.pipeline, error, observer).await;
            drop(paused.pipeline);
            self.remove_exact(&cache_key, &identity, invocation_id);
            let _ = paused.settlement_tx.send(result);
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
        let (input_failure, mut input_failure_rx) = watch::channel(None);
        let start = async {
            if control.cancellation().is_requested() {
                return Err(cancelled_before_start());
            }
            let (input_sender, input_receiver) = SessionTurnInputReceiver::channel();
            self.activate(
                &cache_key,
                ActiveInvocation {
                    identity: identity.clone(),
                    invocation_id,
                    control: control.clone(),
                    input: input_sender,
                    pipeline: pipeline.clone(),
                    input_failure,
                },
            )?;
            let session = self
                .session(session_context.clone(), &control, Some(invocation_id))
                .await?
                .session;
            // Only the Provider copy receives private instructions. The admitted
            // message and the public transcript preserve the original content.
            let mut continuity_goal = None;
            let input = if params.intent == agent_protocol::AgentRunIntent::RespondUserAction {
                params.input
            } else if crate::settlement::is_primary_context(&params.context) {
                // Internal deliveries (including joined results) are not user goals.
                continuity_goal = Some(
                    if params.agent_origin.is_none() && params.automation_origin.is_none() {
                        continuity_text(&params.input)
                    } else {
                        String::new()
                    },
                );
                let render = self
                    .inner
                    .services
                    .primary_prompt
                    .as_ref()
                    .ok_or_else(TalosError::authorization_denied)?;
                render(
                    &params.context,
                    params.agent_origin.as_ref(),
                    params.automation_origin.as_ref(),
                    params.input,
                )
                .await?
            } else if let Some(origin) = &params.agent_origin {
                continuity_goal = Some(continuity_text(&params.input));
                self.work_prompt(origin, params.input)?
            } else {
                params.input
            };
            let turn = SessionTurnParams {
                context: params.context,
                initial_input: input,
                continuity_goal,
                continuation: continuation.clone(),
                input: input_receiver,
                events: provider_sink,
                control: AgentOperationControl::from_run_control(&control),
            };
            control
                .tasks()
                .spawn(move |_cancellation| async move {
                    RunTaskCompletion::Confirmed(session.turn(turn).await)
                })
                .map_err(|error| {
                    if control.cancellation().is_requested() {
                        cancelled_before_start()
                    } else {
                        spawn_error(error)
                    }
                })
        }
        .await;
        let provider_task = match start {
            Ok(task) => task,
            Err(error) => {
                let result = self
                    .settle_execution_failure(
                        (&cache_key, &identity, invocation_id),
                        &pipeline,
                        continuation,
                        error,
                        observer,
                    )
                    .await;
                drop(pipeline);
                self.remove_exact(&cache_key, &identity, invocation_id);
                let _ = settlement_tx.send(result);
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
            drop(pipeline);
            self.mark_cleanup_pending(&cache_key, &identity, invocation_id, control, &lifecycle);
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
                .then(|| TalosError::new(ErrorCode::Cancelled, "Agent run was interrupted"))
            })
            .or(input_error);
        let completion = match provider_result {
            Ok(completion) => completion,
            Err(error) => Err(TalosError::from_source(
                ErrorCode::InternalError,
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
            (None, Ok(SessionTurnResult::Completed { stop_reason })) => {
                settle_completed(&pipeline, stop_reason, observer).await
            }
            (
                None,
                Ok(SessionTurnResult::WaitingForInput {
                    pending,
                    continuation,
                }),
            ) => {
                match settle_waiting(
                    &pipeline,
                    *pending,
                    &continuation,
                    &self.inner.execution_store,
                    &session_context,
                )
                .await
                {
                    Ok(settlement) => Ok(settlement),
                    Err(error) => self
                        .cancel_abandoned_waiting(
                            &cache_key,
                            &identity,
                            invocation_id,
                            continuation,
                        )
                        .await
                        .and(Err(error)),
                }
            }
            // A live approval can race interruption or an input delivery failure.
            (Some(error), Ok(SessionTurnResult::WaitingForInput { continuation, .. })) => {
                self.settle_execution_failure(
                    (&cache_key, &identity, invocation_id),
                    &pipeline,
                    Some(continuation),
                    error,
                    observer,
                )
                .await
            }
            (Some(error), _) | (None, Err(error)) => {
                settle_failure(&pipeline, error, observer).await
            }
        };
        // Ingress drains progress to EOF before releasing its Session reservation.
        drop(pipeline);
        self.remove_exact(&cache_key, &identity, invocation_id);
        let _ = settlement_tx.send(result);
    }

    async fn settle_execution_failure(
        &self,
        target: (&SessionCacheKey, &AgentTurnRef, u64),
        pipeline: &AgentEventPipeline,
        continuation: Option<AgentContinuationRef>,
        error: TalosError,
        observer: Option<TerminalObserver<'_>>,
    ) -> AgentResult<AgentRunSettlement> {
        if error.is_code(ErrorCode::RunCleanupUnconfirmed) {
            return Err(error);
        }
        if let Some(continuation) = continuation {
            let (cache_key, identity, invocation_id) = target;
            self.cancel_abandoned_waiting(cache_key, identity, invocation_id, continuation)
                .await?;
        }
        settle_failure(pipeline, error, observer).await
    }
}

//! Durable recovery and replay for the existing Harness execution lifecycle.
use super::DefaultAgentHarness;
use agent_protocol::*;
use std::time::Duration;
use talos_agent::{AgentEventPipeline, AgentProvider};
use talos_agent_api::{AgentEvent, AgentEventPayload};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;
use tokio::sync::{mpsc, oneshot};

pub(crate) struct WaitingRunState {
    pub checkpoint: AgentRunCheckpoint,
    pub continuation: talos_agent_api::AgentContinuationRef,
}

/// Restore only the exact locally waiting Turn, never caller-supplied Provider state.
pub(crate) async fn waiting_run_state(
    store: &SqliteExecutionStore,
    params: &AgentRunParams,
) -> TalosResult<Option<WaitingRunState>> {
    match params.intent {
        AgentRunIntent::Start | AgentRunIntent::Retry { .. } => return Ok(None),
        AgentRunIntent::RespondUserAction => {}
    }
    let identity = params.context.identity();
    let state = store.execution_state(&params.context.session).await?;
    if !state.is_some_and(|state| state.active_turn.as_ref() == Some(&identity)) {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Execution continuation is unavailable for this Turn.",
        ));
    }
    let (event, settlement) = store.settlement(&identity).await?.ok_or_else(|| {
        TalosError::new(
            ErrorCode::Conflict,
            "Execution continuation is unavailable.",
        )
    })?;
    let (
        AgentEventPayload::WaitingForInput(pending),
        AgentExecutionSettlement::WaitingForInput { .. },
    ) = (event.payload, settlement)
    else {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Execution Turn is not waiting for a User action.",
        ));
    };
    let continuation = store
        .waiting_continuation(&params.context.session, &identity, event.sequence)
        .await?;
    let (action_id, response) = params.user_action_response().ok_or_else(|| {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "A waiting Turn requires one User action response.",
        )
    })?;
    if action_id != pending.action_id() {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "User action response does not match the waiting Turn.",
        ));
    }
    match pending {
        talos_agent_api::AgentPendingInput::UserAction { action } => {
            action.params.validate_response(response)?
        }
        talos_agent_api::AgentPendingInput::Message { .. } => {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Execution waiting input does not define a typed User action.",
            ))
        }
    }
    let checkpoint = store.checkpoint(&identity).await?.ok_or_else(|| {
        TalosError::new(
            ErrorCode::Conflict,
            "Execution waiting checkpoint is unavailable.",
        )
    })?;
    if checkpoint.last_sequence != event.sequence {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Execution waiting checkpoint does not match its settlement.",
        ));
    }
    Ok(Some(WaitingRunState {
        checkpoint,
        continuation,
    }))
}

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) async fn admitted_run(
        &self,
        params: &AgentRunParams,
    ) -> AgentResult<Option<Vec<AgentEvent>>> {
        let session = params.context.session.clone();
        if self
            .inner
            .execution_store
            .is_retired(&session.session_id)
            .await?
        {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Execution Session was permanently deleted.",
            ));
        }
        let state = self.inner.execution_store.execution_state(&session).await?;
        let generation = state
            .as_ref()
            .map_or(0, |state| state.history_cursor.history_generation);
        if params
            .context
            .history_cursor
            .as_ref()
            .map_or(0, |cursor| cursor.history_generation)
            != generation
        {
            return Err(TalosError::new(
                ErrorCode::EventCursorExpired,
                "Execution command targets a cleared Session generation.",
            ));
        }
        let command = AgentExecutionCommand::Run {
            params: Box::new(params.clone()),
        };
        self.inner
            .execution_store
            .admission(&session, &params.context.identity(), &command)
            .await
    }

    pub(super) async fn replay(
        &self,
        session: AgentSessionContext,
        events: Vec<AgentEvent>,
    ) -> TalosResult<AgentRunExecution> {
        let identity = events
            .first()
            .ok_or_else(|| TalosError::internal("Execution replay admission is empty."))?
            .identity
            .clone();
        let sequence = events.last().expect("nonempty admission").sequence;
        let (tx, rx) = mpsc::channel(32);
        let (settled_tx, settled_rx) = oneshot::channel();
        let (start_tx, start_rx) = oneshot::channel();
        let store = self.inner.execution_store.clone();
        tokio::spawn(async move {
            if start_rx.await.is_err() {
                return;
            }
            let mut after_cursor = None;
            loop {
                let page = match store
                    .read_events(AgentSessionEventsParams {
                        session: session.clone(),
                        after_cursor,
                        limit: MAX_EXECUTION_PAGE_EVENTS,
                    })
                    .await
                {
                    Ok(page) => page,
                    Err(error) => {
                        let _ = settled_tx.send(Err(error));
                        return;
                    }
                };
                for committed in page.events {
                    if committed.event.identity != identity || committed.event.sequence <= sequence
                    {
                        continue;
                    }
                    if let Some(settlement) = committed.settlement {
                        let outcome = match settlement {
                            AgentExecutionSettlement::WaitingForInput { metrics } => {
                                AgentRunSettlement::WaitingForInput {
                                    event: committed.event,
                                    metrics,
                                }
                            }
                            AgentExecutionSettlement::Finished { metrics, .. } => {
                                let result = match &committed.event.payload {
                                    AgentEventPayload::TurnFailed(failed) => {
                                        Err(failed.error.clone().into())
                                    }
                                    _ => Ok(()),
                                };
                                AgentRunSettlement::Finished {
                                    event: committed.event,
                                    metrics,
                                    result,
                                }
                            }
                        };
                        drop(tx);
                        let _ = settled_tx.send(Ok(outcome));
                        return;
                    }
                    if tx.send(committed.event).await.is_err() {
                        return;
                    }
                }
                after_cursor = Some(page.next_cursor);
                if !page.has_more {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        });
        Ok(AgentRunExecution {
            admission: AgentAdmission {
                events,
                permit: AgentAdmissionPermit::new(async move {
                    start_tx.send(()).map_err(|_| {
                        TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "Execution replay closed before admission.",
                        )
                    })
                }),
            },
            events: AgentProgressEventReceiver::new(rx),
            settlement: AgentRunSettlementReceiver::new(settled_rx),
        })
    }
}

impl<P: AgentProvider> DefaultAgentHarness<P> {
    pub(super) async fn admit_execution(
        &self,
        pipeline: &AgentEventPipeline,
        admitted_control: &std::sync::Arc<talos_run_control::ActiveRunControl>,
        expected_invocation_id: u64,
        session: &AgentSessionContext,
        command: &AgentExecutionCommand,
        events: Vec<AgentEvent>,
    ) -> AgentResult<()> {
        if !self
            .inner
            .accepting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(TalosError::new(
                ErrorCode::Cancelled,
                "Agent execution is stopping.",
            ));
        }
        let identity = events
            .first()
            .ok_or_else(|| TalosError::internal("Agent admission has no events"))?
            .identity
            .clone();
        let executable = self
            .inner
            .active
            .get(&super::SessionCacheKey::from(session))
            .is_some_and(|active| match active.value() {
                super::ActiveOperation::Reserved {
                    identity: reserved,
                    invocation_id,
                    control,
                } => {
                    reserved == &identity
                        && *invocation_id == expected_invocation_id
                        && std::sync::Arc::ptr_eq(control, admitted_control)
                        && !control.cancellation().is_requested()
                }
                _ => false,
            });
        if !executable {
            return Err(TalosError::new(
                ErrorCode::Cancelled,
                "Agent admission was cancelled before execution.",
            ));
        }
        pipeline
            .admit(
                super::event_journal(self.inner.execution_store.clone()),
                session.clone(),
                command,
                events,
            )
            .await?;
        self.inner
            .execution_store
            .observe_cancellation(identity, admitted_control.cancellation());
        Ok(())
    }
}

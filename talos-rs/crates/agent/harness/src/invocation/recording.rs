//! Durable recovery and admission registration for the Harness execution lifecycle.
use super::DefaultAgentHarness;
use agent_protocol::*;
use talos_agent::{AgentEventPipeline, AgentProvider};
use talos_agent_api::{AgentEvent, AgentEventPayload};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::SqliteExecutionStore;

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

//! Local Session policy for subsequent Turn admission.
use crate::turn::{AgentExecutionDriver, LocalResourceBinder};
use agent_protocol::{AgentContext, AgentRunParams, AgentRunSettlement};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::oneshot;

/// Authenticated Session policy without a live Turn, credential or journal cursor.
/// The Session gate revokes the handle on replacement or configuration changes.
#[derive(Debug)]
pub struct BoundSession {
    pub(crate) context: AgentContext,
    pub(crate) peer: String,
    pub(crate) owner: Option<String>,
}

impl BoundSession {
    pub fn context(&self) -> &AgentContext {
        &self.context
    }

    /// Reuse the same unified Turn admission as client Start.
    pub(crate) async fn start(
        self: &Arc<Self>,
        execution: &AgentExecutionDriver,
        mut params: AgentRunParams,
        bind: LocalResourceBinder,
        before_commit: Option<agent_protocol::AgentFuture<'static, TalosResult<()>>>,
    ) -> TalosResult<oneshot::Receiver<TalosResult<AgentRunSettlement>>> {
        if params.context.session.session_id != self.context.session.session_id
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
                execution
                    .durable_state(&self.context.session)
                    .await?
                    .history_cursor,
            ),
            ..self.context.clone()
        };
        params.validate()?;
        execution
            .start_bound(self, params, bind, before_commit)
            .await
    }
}

impl AgentExecutionDriver {
    /// The Session reservation fences other admissions and generation changes.
    /// Rejection drops the unconsumed reservation before any Provider is started.
    pub(crate) async fn validate_retry_attempt(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> TalosResult<()> {
        use talos_agent_api::AgentEventPayload;
        let store = self.execution_store.as_ref().ok_or_else(|| {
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

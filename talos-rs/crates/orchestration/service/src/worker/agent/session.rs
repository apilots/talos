//! Worker-local Session policy for subsequent Turn admission.
use crate::worker::ingress::{LocalResourceBinder, WorkerExecution};
use agent_protocol::{AgentContext, AgentRunExecution, AgentRunParams, NodeAuth};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};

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

    /// Reuse the same paused admission as external Start. The caller consumes
    /// the permit once it owns the result. Journal recording then outlives
    /// both projection receivers.
    pub async fn start(
        self: &Arc<Self>,
        worker: &WorkerExecution,
        auth: &NodeAuth,
        mut params: AgentRunParams,
        bind: LocalResourceBinder,
    ) -> TalosResult<AgentRunExecution> {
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
                worker
                    .durable_state(&self.context.session)
                    .await?
                    .history_cursor,
            ),
            ..self.context.clone()
        };
        params.validate()?;
        worker
            .admit_start(auth, params, &self.peer, Some(self), |auth, session| {
                bind(auth, session)
            })
            .await?
    }
}

impl WorkerExecution {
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
                "Worker execution history is unavailable.",
            )
        })?;
        if store.active_turn_state(session_id).await?.is_some() {
            return Err(TalosError::new(ErrorCode::ActiveTurnRunning,
                "The original turn is still active; reconnect to the existing event stream instead."));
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

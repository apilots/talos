//! Worker-local Session policy for subsequent Turn admission.
use crate::ingress::{LocalResourceBinder, WorkerExecution};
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

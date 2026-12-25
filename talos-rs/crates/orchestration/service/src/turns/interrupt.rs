use super::{AgentExecutionDriver, TurnService};
use agent_protocol::AgentInterruptParams;
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_error::{TalosError, TalosResult};

impl TurnService {
    pub(crate) async fn interrupt_canonical_turn(
        &self,
        session: &talos_store::session::SessionRecord,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        let _ownership = self.pin_session(&session.id)?;
        self.reconcile_session_on_acquisition(&session.id).await?;
        let identity = AgentTurnRef::new(&session.id, turn_id);
        let terminal_waiter = self.execution.terminal_commit_waiter(&identity);
        let cleanup = match self
            .execution
            .interrupt_turn(
                AgentInterruptParams {
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id.clone(),
                    identity: identity.clone(),
                },
                &self.execution.require_peer_id()?,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::Conflict
                        | talos_error::ErrorCode::ResourceNotFound
                        | talos_error::ErrorCode::RunCleanupUnconfirmed
                ) =>
            {
                // Distinguish a stale target from an unconfirmed cleanup using the owner.
                let scope = self
                    .execution
                    .sessions
                    .build_agent_session_context(session)
                    .await?;
                if let Some(state) = self.execution.read_session_execution_state(scope).await? {
                    if state.active_turn.as_ref() == Some(&identity) {
                        return Err(error);
                    }
                    if state.active_turn.is_none()
                        && state.handoff_ready
                        && state.history_cursor.completed_turn_id.as_deref() == Some(turn_id)
                    {
                        if error.is_code(talos_error::ErrorCode::RunCleanupUnconfirmed) {
                            return Err(error);
                        }
                        if let Err(reconcile_error) = self
                            .reconcile_session_on_acquisition(&identity.session_id)
                            .await
                        {
                            talos_logging::report_error(&reconcile_error);
                        }
                        return Ok(AgentInterruptOutcome::Completed);
                    }
                    if state.active_turn.is_some() || state.handoff_ready {
                        return Err(missing_active_turn(&identity));
                    }
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        if matches!(cleanup, AgentInterruptOutcome::CleanupUnconfirmed { .. }) {
            return Ok(cleanup);
        }
        if let Some(waiter) = terminal_waiter {
            AgentExecutionDriver::wait_for_terminal_commit(waiter).await?;
            return Ok(cleanup);
        }
        // Waiting and autonomous Turns do not have a local delivery task.
        if let Err(error) = self.reconcile_execution_events(&identity.session_id).await {
            self.execution.report_warning(&identity, error).await;
            let service = self.clone();
            self.execution.spawn_delivery(async move {
                service
                    .retry_execution_delivery(&identity.session_id, true)
                    .await;
            });
        }
        Ok(cleanup)
    }
}

fn missing_active_turn(identity: &AgentTurnRef) -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ResourceNotFound,
        format!(
            "active turn `{}` for session `{}`",
            identity.turn_id, identity.session_id
        ),
    )
}

impl crate::TalosService {
    pub async fn cancel_active_turn(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        turn_id: &str,
    ) -> crate::ServiceResult<AgentInterruptOutcome> {
        let session = self.access.load_session_binding(actor, session_id).await?;
        self.ensure_session_execution_ready(&session).await?;
        self.turns.interrupt_canonical_turn(&session, turn_id).await
    }

    pub async fn interrupt_turn(
        &self,
        actor: &crate::Actor,
        request: talos_agent_api::InterruptTurnRequest,
    ) -> crate::ServiceResult<talos_agent_api::InterruptTurnResponse> {
        let identity = request.identity;
        let outcome = self
            .cancel_active_turn(actor, &identity.session_id, &identity.turn_id)
            .await?;
        Ok(talos_agent_api::InterruptTurnResponse { identity, outcome })
    }
}

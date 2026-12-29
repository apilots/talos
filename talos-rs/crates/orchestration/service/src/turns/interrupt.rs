use super::{DeliveryTracker, TurnService};
use agent_protocol::AgentInterruptParams;
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_error::{TalosError, TalosResult};

impl TurnService {
    pub(crate) async fn interrupt_canonical_turn(
        &self,
        session: &talos_store::session::SessionBinding,
        turn_id: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        let _ownership = self.pin_session(&session.id)?;
        self.reconcile_session_on_acquisition(&session.id).await?;
        let identity = AgentTurnRef::new(&session.id, turn_id);
        let terminal_waiter = self.delivery.terminal_commit_waiter(&identity);
        let cleanup = match self
            .execution()
            .interrupt_turn(
                AgentInterruptParams {
                    provider_kind: session.provider_kind,
                    bound_agent_id: session.bound_agent_id.clone(),
                    identity: identity.clone(),
                },
                &self.core.require_peer_id()?,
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
                let scope = self.sessions.build_agent_session_context(session).await?;
                if let Some(state) = self.core.read_session_execution_state(scope).await? {
                    if state.active_turn.as_ref() == Some(&identity) {
                        return Err(error);
                    }
                    if settled_after_interrupt(&state, turn_id) {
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
            DeliveryTracker::wait_for_terminal_commit(waiter).await?;
            return Ok(cleanup);
        }
        // Waiting and autonomous Turns do not have a local delivery task.
        if let Err(error) = self.reconcile_execution_events(&identity.session_id).await {
            self.report_warning(&identity, error).await;
            let service = self.clone();
            self.delivery.spawn(async move {
                service
                    .retry_execution_delivery(&identity.session_id, true)
                    .await;
            });
        }
        Ok(cleanup)
    }
}

pub(super) fn settled_after_interrupt(
    state: &agent_protocol::SessionExecutionState,
    turn_id: &str,
) -> bool {
    state.active_turn.is_none()
        && state.handoff_ready
        && state.history_cursor.completed_turn_id.as_deref() == Some(turn_id)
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
        let session = self
            .access
            .load_observation_binding(actor, session_id)
            .await?;
        if session.session_kind == talos_types::SessionKind::Work {
            return Err(TalosError::authorization_denied());
        }
        if let Some(root) = &session.tree_root_session_id {
            self.turns
                .core
                .execution_store()?
                .side_context(session_id, root)
                .await?;
        }
        self.ensure_session_execution_ready(&session).await?;
        if session.session_kind == talos_types::SessionKind::Primary {
            if let Some(live) = self
                .turns
                .core
                .execution_store()?
                .stop_agent_request(session_id, turn_id)
                .await?
            {
                return self.interrupt_agent_work(actor, session_id, live).await;
            }
        }
        self.turns.interrupt_canonical_turn(&session, turn_id).await
    }

    pub(crate) async fn delegation_activity(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        cancel: Option<&str>,
    ) -> TalosResult<talos_types::SessionActivityResponse> {
        let store = self.turns.core.execution_store()?;
        if let Some(id) = cancel {
            let live = store.stop_agent_branch(session_id, id).await?;
            let outcome = self.interrupt_agent_work(actor, session_id, live).await?;
            if matches!(outcome, AgentInterruptOutcome::CleanupUnconfirmed { .. }) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::RunCleanupUnconfirmed,
                    "The Agent has not confirmed cancellation.",
                ));
            }
            self.turns.dispatch_agent_operations().await;
        }
        let snapshot = store.agent_delegations(session_id).await?;
        Ok(talos_types::SessionActivityResponse::Delegations {
            items: snapshot.items,
            completed_ids: (!snapshot.completed_ids.is_empty()).then_some(snapshot.completed_ids),
        })
    }

    pub(crate) async fn interrupt_agent_work(
        &self,
        actor: &crate::Actor,
        session_id: &str,
        live: Vec<AgentTurnRef>,
    ) -> TalosResult<AgentInterruptOutcome> {
        if let Some(automation) = &self.session_automation {
            automation.emit(session_id);
        }
        let mut result = Ok(AgentInterruptOutcome::Cancelled);
        for target in live {
            let binding = match self
                .access
                .load_root_binding(actor, &target.session_id)
                .await
            {
                Ok(binding) => binding,
                Err(error) => {
                    result = result.and(Err(error));
                    continue;
                }
            };
            match self
                .turns
                .interrupt_canonical_turn(&binding, &target.turn_id)
                .await
            {
                // A completed branch may already have yielded its Session to another Turn.
                Err(error) if error.is_code(talos_error::ErrorCode::ResourceNotFound) => {}
                Err(error) => result = result.and(Err(error)),
                Ok(outcome @ AgentInterruptOutcome::CleanupUnconfirmed { .. })
                    if result.is_ok() =>
                {
                    result = Ok(outcome);
                }
                _ => {}
            }
        }
        result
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

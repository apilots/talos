use super::TurnService;
use agent_protocol::{AgentRunIntent, AgentRunParams};
use talos_agent_api::{
    AgentEventPayload as CanonicalAgentEventPayload, AgentMessageRole, AgentTurnRef,
};
use talos_error::{TalosError, TalosResult};
use talos_types::{UserActionResponse, UserActionState};

impl TurnService {
    pub(super) async fn wait_for_action_handoff(
        &self,
        identity: &AgentTurnRef,
        action_id: &str,
    ) -> TalosResult<bool> {
        let Some(mut release) = self.core.session_gate.turn_release(identity) else {
            return Ok(false);
        };
        let Some((event, agent_protocol::AgentExecutionSettlement::WaitingForInput { .. })) =
            self.core.execution_store()?.settlement(identity).await?
        else {
            return Ok(false);
        };
        if event.identity != *identity
            || event.sequence <= *release.borrow()
            || !matches!(event.payload, CanonicalAgentEventPayload::WaitingForInput(pending) if pending.action_id() == action_id)
        {
            return Ok(false);
        }
        // Release only signals that normal admission can be attempted. The
        // Gate and Harness still verify cleanup, binding, checkpoint and action.
        tokio::select! {
            _ = self.core.stopped.cancelled() => Err(talos_harness::execution_unavailable()),
            _ = release.changed() => Ok(true),
        }
    }

    pub(crate) async fn submit_user_action(
        &self,
        session: talos_store::session::SessionRecord,
        turn_id: &str,
        action_id: &str,
        response: UserActionResponse,
        command: Option<agent_protocol::AgentCommandIdentity>,
    ) -> TalosResult<UserActionState> {
        let identity = AgentTurnRef::new(&session.id, turn_id);
        let ownership = self.pin_session(&identity.session_id)?;
        let context = self
            .sessions
            .build_agent_context(&session, identity.clone())
            .await?;
        // A completed response has no live admission to promote on replay.
        if context
            .history_cursor
            .as_ref()
            .and_then(|c| c.completed_turn_id.as_deref())
            == Some(turn_id)
        {
            if let Some(state) = self
                .committed_action_response(context.session.clone(), &identity, action_id, &response)
                .await?
            {
                return Ok(state);
            }
        }
        let message = crate::turns::completed_user_action_message(
            turn_id,
            &format!("msg_action_{action_id}"),
            action_id,
            response.clone(),
            chrono::Utc::now().timestamp(),
        )?;
        let scope = context.session.clone();
        if session.session_kind == talos_types::SessionKind::Standard
            && session.provider_kind == talos_types::AgentProviderKind::Kernel
        {
            if let Some(mut release) = self.core.session_gate.turn_release(&identity) {
                let result = self
                    .admit_running_input(
                        &session,
                        agent_protocol::AgentInputParams {
                            agent_origin: None,
                            identity: identity.clone(),
                            command: command.clone(),
                            session_input: None,
                            provider_kind: session.provider_kind,
                            bound_agent_id: session.bound_agent_id.clone(),
                            input: message.clone(),
                        },
                    )
                    .await;
                match result {
                    Ok(()) => return Ok(UserActionState::Resuming),
                    Err(e) if e.is_code(talos_error::ErrorCode::ActiveTurnRunning) => {
                        tokio::select! {
                            _ = self.core.stopped.cancelled() => return Err(talos_harness::execution_unavailable()),
                            _ = release.changed() => {}
                        }
                    }
                    Err(e) if e.is_code(talos_error::ErrorCode::ResourceNotFound) => {
                        // Settlement can win after the entry check but before live admission.
                        self.wait_for_action_handoff(&identity, action_id).await?;
                    }
                    Err(e) if e.is_code(talos_error::ErrorCode::IdempotencyConflict) => {
                        return self
                            .committed_action_response(scope, &identity, action_id, &response)
                            .await?
                            .ok_or(e);
                    }
                    Err(e) if e.is_code(talos_error::ErrorCode::Conflict) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let params = AgentRunParams {
            child_start: None,
            agent_origin: None,
            session_input: None,
            subagent_limit: None,
            command,
            automation_origin: None,
            context,
            input: message,
            intent: AgentRunIntent::RespondUserAction,
        };
        let completion = match self
            .execution()
            .start_with_admission(
                identity.clone(),
                crate::turns::session_gate::RunAdmission::Continuation,
                async { Ok(params) },
            )
            .await
        {
            Ok(completion) => completion,
            Err(error)
                if matches!(
                    error.error_code(),
                    talos_error::ErrorCode::Conflict
                        | talos_error::ErrorCode::IdempotencyConflict
                        | talos_error::ErrorCode::ResourceNotFound
                        | talos_error::ErrorCode::ActiveTurnRunning
                ) =>
            {
                // A concurrent reply can have committed before this continuation was rejected.
                let state = self
                    .committed_action_response(scope, &identity, action_id, &response)
                    .await?;
                if let Some(state) = state {
                    return Ok(state);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        self.spawn_turn_completion(identity, completion, ownership);
        Ok(UserActionState::Resuming)
    }
}

impl TurnService {
    /// Only replay an exact response confirmed by the owning journal.
    async fn committed_action_response(
        &self,
        session: agent_protocol::AgentSessionContext,
        identity: &AgentTurnRef,
        action_id: &str,
        response: &UserActionResponse,
    ) -> TalosResult<Option<UserActionState>> {
        let mut state = None;
        self.delivery
            .event_service
            .scan_history(&session, identity, 1, |fact| {
                if fact.event.identity != *identity {
                    return Ok(false);
                }
                match fact.event.payload {
                    CanonicalAgentEventPayload::MessageCompleted(message)
                        if message.role == AgentMessageRole::User =>
                    {
                        if let Some((_, value)) = message
                            .user_action_response()
                            .filter(|(id, _)| *id == action_id)
                        {
                            if value != response {
                                return Err(TalosError::new(
                                    talos_error::ErrorCode::IdempotencyConflict,
                                    "A different response was already committed for this action.",
                                ));
                            }
                            state = Some(UserActionState::Resuming);
                        }
                    }
                    CanonicalAgentEventPayload::WaitingForInput(_) if state.is_some() => {
                        state = Some(UserActionState::ResponseAccepted);
                    }
                    CanonicalAgentEventPayload::TurnCompleted(_) => {
                        state = state.map(|_| UserActionState::Resolved);
                        return Ok(true);
                    }
                    CanonicalAgentEventPayload::TurnFailed(_) => {
                        state = state.map(|_| {
                            if matches!(
                                response,
                                UserActionResponse::SandboxApproval(
                                    talos_types::SandboxApprovalDecision::Cancel
                                ) | UserActionResponse::Form(
                                    talos_types::UserFormResponse::Cancelled
                                )
                            ) {
                                UserActionState::Cancelled
                            } else {
                                UserActionState::ResumeFailed
                            }
                        });
                        return Ok(true);
                    }
                    _ => {}
                }
                Ok(false)
            })
            .await?;
        if matches!(
            state,
            Some(UserActionState::Resuming | UserActionState::ResponseAccepted)
        ) && self
            .delivery
            .event_service
            .display_active_turn(&identity.session_id)
            .await?
            .is_some_and(|active| active.identity == *identity && active.cancellation_requested)
        {
            return Ok(Some(UserActionState::ExecutionUnknown));
        }
        Ok(state)
    }
}

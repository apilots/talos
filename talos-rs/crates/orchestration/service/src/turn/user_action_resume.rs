use super::*;
use talos_agent_api::{AgentMessageBlockContent, AgentMessageRole, AgentUserContent};

impl TurnService {
    pub(crate) async fn submit_user_action(
        &self,
        session: talos_store::session::SessionRecord,
        turn_id: &str,
        action_id: &str,
        response: UserActionResponse,
        command: Option<talos_store::session::CommandLease>,
    ) -> TalosResult<UserActionState> {
        let identity = AgentTurnRef::new(&session.id, turn_id);
        let ownership = self.pin_session(&identity.session_id)?;
        let context = self
            .execution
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
                self.release_command(command).await;
                return Ok(state);
            }
        }
        let message = crate::turn::completed_user_action_message(
            turn_id,
            &format!("msg_action_{action_id}"),
            action_id,
            response.clone(),
            command.as_ref().map_or_else(
                || chrono::Utc::now().timestamp(),
                |command| command.created_at / 1_000,
            ),
        )?;
        let scope = context.session.clone();
        let params = AgentRunParams {
            session_input: None,
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context,
            input: message,
            intent: AgentRunIntent::RespondUserAction,
        };
        let completion = match self
            .execution
            .start(
                identity.clone(),
                &session.execution_node_id,
                async { Ok(params) },
                command.clone(),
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
                    self.release_command(command).await;
                    return Ok(state);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        self.spawn_turn_completion(identity, &session.execution_node_id, completion, ownership);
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
        self.execution
            .event_service
            .scan_history(
                (self.execution.coordinator.as_ref(), &session),
                identity,
                1,
                |fact| {
                    if fact.event.identity != *identity {
                        return Ok(false);
                    }
                    match fact.event.payload {
                        CanonicalAgentEventPayload::MessageCompleted(message)
                            if message.role == AgentMessageRole::User
                                && message.blocks.len() == 1 =>
                        {
                            if let AgentMessageBlockContent::UserContent(
                                AgentUserContent::UserActionResponse {
                                    action_id: submitted,
                                    response: value,
                                },
                            ) = &message.blocks[0].content
                            {
                                if submitted == action_id {
                                    if value != response {
                                        return Err(TalosError::new(
                                            talos_error::ErrorCode::IdempotencyConflict,
                                            "A different response was already committed for this action.",
                                        ));
                                    }
                                    state = Some(UserActionState::Resuming);
                                }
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
                },
            )
            .await?;
        if matches!(
            state,
            Some(UserActionState::Resuming | UserActionState::ResponseAccepted)
        ) && self
            .execution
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

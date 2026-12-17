use super::*;

impl TurnService {
    pub(crate) async fn submit_retry(
        &self,
        actor: &crate::Actor,
        session: SessionRecord,
        request: TurnRetryParams,
    ) -> TalosResult<StartTurnResponse> {
        validate_retry_request(&request)?;
        validate_user_input(&request.input)?;
        let idempotency_key = retry_idempotency_key(&request);
        let mut prepared = None;
        if let Some(nodes) = &self.nodes {
            let wake_wait = nodes
                .managed_request_wait(&session.execution_node_id)
                .await?;
            if !wake_wait.is_zero() {
                let hash = turn_submission_hash(&session.id, &request.input, None, None)?;
                let reservation = self
                    .reserve_turn_submission(
                        &session.id,
                        Some((&idempotency_key, hash)),
                        None,
                        wake_wait,
                    )
                    .await?;
                let submission = match reservation {
                    StartTurnReservation::Ready(submission) => submission,
                    StartTurnReservation::Completed(response) => return Ok(response),
                };
                let readiness = async {
                    let _ownership = self.pin_session(&session.id)?;
                    self.validate_retry_attempt(&session, &request.retry_of_message_id)
                        .await?;
                    nodes
                        .acquire_managed_worker(actor, &session.execution_node_id)
                        .await?;
                    Ok(())
                }
                .await;
                if let Err(error) = readiness {
                    self.release_start_turn(submission).await;
                    return Err(error);
                }
                prepared = Some(submission);
            }
        }
        self.submit_turn(
            session,
            TurnSubmission {
                origin: None,
                delivery_input: None,
                queue_message_id: None,
                input: request.input,
                retry_of_message_id: Some(request.retry_of_message_id),
                git_placement: None,
            },
            Some(idempotency_key),
            prepared,
            None,
        )
        .await
    }

    pub(super) async fn validate_retry_attempt(
        &self,
        session: &SessionRecord,
        retry_of_message_id: &str,
    ) -> TalosResult<()> {
        let session_id = &session.id;
        self.preflight_projected_turn(session).await?;
        if self.canonical_active_turn(session_id).await?.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::ActiveTurnRunning,
                "The original turn is still active; reconnect to the existing event stream instead."
                    .to_string(),
            ));
        }
        let terminal = self
            .execution
            .execution_store
            .get_agent_terminal_event_by_initial_message(session_id, retry_of_message_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::RetrySourceMismatch,
                    "retry_of_message_id does not identify the initial message of a terminal turn."
                        .to_string(),
                )
            })?;
        match terminal.event.payload {
            talos_agent_api::AgentEventPayload::TurnCompleted(_) => Err(TalosError::new(
                talos_error::ErrorCode::RetrySourceCompleted,
                "The original turn has already completed; refresh session history instead."
                    .to_string(),
            )),
            talos_agent_api::AgentEventPayload::TurnFailed(_) => Ok(()),
            talos_agent_api::AgentEventPayload::TurnStarted(_)
            | talos_agent_api::AgentEventPayload::MessageStarted(_)
            | talos_agent_api::AgentEventPayload::MessageBlockStarted(_)
            | talos_agent_api::AgentEventPayload::MessageBlockDelta(_)
            | talos_agent_api::AgentEventPayload::MessageBlockCompleted(_)
            | talos_agent_api::AgentEventPayload::MessageSnapshot(_)
            | talos_agent_api::AgentEventPayload::MessageCompleted(_)
            | talos_agent_api::AgentEventPayload::WaitingForInput(_)
            | talos_agent_api::AgentEventPayload::MetricsUpdated(_) => Err(TalosError::internal(
                "terminal Agent event query returned a nonterminal fact",
            )),
        }
    }
}

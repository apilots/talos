use super::TurnService;
use agent_protocol::AgentInputParams;
use sha2::{Digest, Sha256};
use talos_agent_api::{SubmitTurnInput, SubmitTurnInputRequest, SubmitTurnInputResponse};
use talos_error::{ErrorCode, TalosError, TalosResult};

impl TurnService {
    /// Deliver one typed input through the single running/waiting Turn boundary.
    pub(crate) async fn submit_turn_input(
        &self,
        session: talos_store::session::SessionRecord,
        request: SubmitTurnInputRequest,
    ) -> TalosResult<SubmitTurnInputResponse> {
        let service = self.clone();
        super::await_admission(self.delivery.track_admission()?, async move {
            service.submit_turn_input_owned(session, request).await
        })
        .await
    }

    async fn submit_turn_input_owned(
        &self,
        session: talos_store::session::SessionRecord,
        request: SubmitTurnInputRequest,
    ) -> TalosResult<SubmitTurnInputResponse> {
        let _admission_guard = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .read_owned()
            .await;
        if session.id != request.identity.session_id {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                format!("Session {} was not found.", request.identity.session_id),
            ));
        }
        if session.session_kind != talos_types::SessionKind::Standard
            && !matches!(request.input, SubmitTurnInput::UserActionResponse { .. })
        {
            return Err(TalosError::authorization_denied());
        }
        validate_client_request_id(request.client_request_id.as_deref())?;
        let proposed = match &request.input {
            SubmitTurnInput::Message { input } => {
                super::validate_active_turn_input(input)?;
                format!("msg_input_{}", uuid::Uuid::new_v4())
            }
            SubmitTurnInput::QueuedMessage { message_id } => message_id.clone(),
            SubmitTurnInput::UserActionResponse { action_id, .. } => {
                format!("msg_action_{action_id}")
            }
        };
        let message_id = proposed;
        let request_id = request
            .client_request_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let command = if let Some(key) = &request.client_request_id {
            let command = agent_protocol::AgentCommandIdentity {
                command: talos_types::IdempotentCommand::TurnInput,
                idempotency_key: key.clone(),
                request_id: request_id.clone(),
                request_hash: turn_input_hash(&request)?,
            };
            if let Some(reply) = self.command_replay(&session.binding(), &command).await? {
                return Ok(SubmitTurnInputResponse {
                    request_id: reply.request_id,
                    identity: request.identity,
                    message_id: reply.message_id,
                });
            }
            Some(command)
        } else {
            None
        };
        let identity = request.identity;
        let replay = command.clone().map(|command| (session.clone(), command));
        let result = match request.input {
            SubmitTurnInput::Message { input } => {
                let message = crate::turns::completed_agent_user_input(
                    &identity.turn_id,
                    &message_id,
                    input,
                    chrono::Utc::now().timestamp(),
                )?;
                self.admit_running_input(
                    &session,
                    AgentInputParams {
                        agent_origin: None,
                        session_input: None,
                        command,
                        provider_kind: session.provider_kind,
                        bound_agent_id: session.bound_agent_id.clone(),
                        identity: identity.clone(),
                        input: message,
                    },
                )
                .await
            }
            SubmitTurnInput::QueuedMessage { .. } => {
                self.steer_queued_message(session, &message_id, &identity.turn_id, command)
                    .await
            }
            SubmitTurnInput::UserActionResponse {
                action_id,
                response,
            } => self
                .submit_user_action(session, &identity.turn_id, &action_id, response, command)
                .await
                .map(|_| ()),
        };
        if let (Err(error), Some((session, command))) = (&result, replay) {
            if super::admission_conflict(error) || error.is_code(ErrorCode::ResourceNotFound) {
                drop(_admission_guard);
                self.core.session_gate.wait_for_admission(&session.id).await;
                if let Some(reply) = self.command_replay(&session.binding(), &command).await? {
                    return Ok(SubmitTurnInputResponse {
                        request_id: reply.request_id,
                        identity,
                        message_id: reply.message_id,
                    });
                }
            }
        }
        result?;
        Ok(SubmitTurnInputResponse {
            request_id,
            identity,
            message_id,
        })
    }
}

fn validate_client_request_id(client_request_id: Option<&str>) -> TalosResult<()> {
    if client_request_id.is_some_and(|request_id| request_id.trim().is_empty()) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "clientRequestId must not be empty",
        ));
    }
    Ok(())
}

fn turn_input_hash(request: &SubmitTurnInputRequest) -> TalosResult<String> {
    let bytes = serde_json::to_vec(request).map_err(|error| {
        TalosError::internal_with_source(
            "Failed to serialize the turn request; technical details were withheld.",
            error,
        )
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl crate::TalosService {
    pub async fn withdraw_turn_input(
        &self,
        actor: &crate::Actor,
        request: talos_agent_api::WithdrawTurnInputRequest,
    ) -> crate::ServiceResult<talos_agent_api::WithdrawTurnInputResponse> {
        validate_client_request_id(Some(&request.client_request_id))?;
        let session = self
            .access
            .load_session(actor, &request.identity.session_id)
            .await?;
        let scope = self
            .sessions
            .build_agent_session_context(&session.binding())
            .await?;
        let events = &self.turns.delivery.event_service;
        let (response, notice) = events
            .journal()
            .await?
            .withdraw_turn_input(&scope, request)
            .await?;
        if let Some(notice) = notice {
            events.broadcast_committed(crate::timeline::mapping::map_timeline_record(notice));
        }
        Ok(response)
    }

    /// Only the owner can enqueue input or answer a pending action. A delegated
    /// child has no owner-controlled Side context and cannot use this path.
    pub(super) async fn load_input_session(
        &self,
        actor: &crate::Actor,
        id: &str,
    ) -> TalosResult<talos_store::session::SessionRecord> {
        let binding = self.access.load_observation_binding(actor, id).await?;
        let mut record = self.sessions.resolve_settings(binding).await?;
        if let Some(root) = &record.tree_root_session_id {
            let store = self.turns.core.execution_store()?;
            let scope = store
                .session_scope(root)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            let generation = store
                .history_generation(&scope)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            let saved = self.side_context(&scope, id, generation).await?;
            record.conf.model_selection = Some(saved.model_selection);
            record.conf.user_permission_mode = saved.permission_mode;
        } else if !self.sessions.supports_execution(id).await? {
            return self.sessions.resolve_read_only_settings(record).await;
        }
        Ok(record)
    }

    pub async fn submit_turn_input(
        &self,
        actor: &crate::Actor,
        request: SubmitTurnInputRequest,
    ) -> crate::ServiceResult<SubmitTurnInputResponse> {
        let identity = request.identity.clone();
        let load = || async {
            let session = self.load_input_session(actor, &identity.session_id).await?;
            if matches!(request.input, SubmitTurnInput::UserActionResponse { .. }) {
                self.sessions
                    .ensure_execution_supported(&identity.session_id)
                    .await?;
            } else if session.session_kind != talos_types::SessionKind::Standard {
                return Err(TalosError::authorization_denied());
            }
            Ok(session)
        };
        let mut session = load().await?;
        // Replay may expose the committed question before its local execution
        // releases the gate. Wait outside the admission lock, then authorize again.
        if let SubmitTurnInput::UserActionResponse { action_id, .. } = &request.input {
            if self
                .turns
                .wait_for_action_handoff(&identity, action_id)
                .await?
            {
                session = load().await?;
            }
        }
        self.turns.submit_turn_input(session, request).await
    }
}

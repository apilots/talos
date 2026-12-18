//! Exact, durable, one-use Tool confirmation bindings.
use super::{
    validation, WorkerDeliveryInput, WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
};
use crate::execution::{database_error, encode, turn::RecordRange, WorkerExecutionStore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{AgentEventPayload, AgentPendingInput, AgentTurnRef};
use talos_error::{TalosError, TalosResult};
use talos_types::{
    SandboxApprovalDecision, SandboxApprovalPresentation, SandboxApprovalReason, SessionSendInput,
    UserActionParams, UserActionResponse,
};

#[derive(Serialize, Deserialize)]
pub(super) struct ConfirmationBinding {
    pub request_hash: String,
    pub target_generation: u64,
    pub caller_generation: u64,
    pub event_offset: i64,
    pub content_hash: String,
}

impl WorkerExecutionStore {
    /// Resolve causal ancestry exclusively from committed admission evidence.
    pub async fn session_send_causal_origin(
        &self,
        caller: &talos_types::AgentCaller,
    ) -> TalosResult<super::WorkerDeliveryCausalOrigin> {
        let parent = self
            .turn_delivery_input(&AgentTurnRef::new(&caller.session_id, &caller.turn_id))
            .await?;
        Ok(match parent {
            Some(parent_delivery_id) => {
                super::WorkerDeliveryCausalOrigin::FollowUp { parent_delivery_id }
            }
            None => super::WorkerDeliveryCausalOrigin::FreshTurn,
        })
    }

    pub(super) async fn confirmation_read_gates(
        &self,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<Vec<tokio::sync::OwnedRwLockReadGuard<()>>> {
        let mut ids = vec![];
        if let WorkerDeliveryRequester::Tool { caller, .. } = &request.requester {
            ids.push(caller.session_id.as_str());
        }
        if let WorkerDeliveryInput::Forward { source_turn, .. } = &request.input {
            ids.push(source_turn.session_id.as_str());
        }
        ids.sort_unstable();
        ids.dedup();
        let mut guards = vec![];
        for id in ids {
            guards.push(self.session_gate(id)?.read_owned().await);
        }
        Ok(guards)
    }

    async fn verify_send_in_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<()> {
        let WorkerDeliveryRequester::Tool {
            caller, user_id, ..
        } = &request.requester
        else {
            return Err(TalosError::authorization_denied());
        };
        let info = validation::validate_primary_session(tx, &caller.session_id, user_id).await?;
        if info.binding.agent_id != caller.agent_id
            || info.active_turn_id.as_deref() != Some(&caller.turn_id)
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    async fn verify_committed_approval(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<()> {
        let WorkerDeliveryRequester::Tool {
            caller, call_id, ..
        } = &request.requester
        else {
            return Err(TalosError::authorization_denied());
        };
        let row: Option<(String, i64)> = sqlx::query_as("SELECT request_json, first_offset FROM turn_admissions WHERE session_id = ? AND generation = (SELECT generation FROM sessions WHERE session_id = ?) AND turn_id = ? AND json_extract(request_json, '$.params.intent') = 'respondUserAction' ORDER BY first_offset DESC LIMIT 1")
            .bind(&caller.session_id).bind(&caller.session_id).bind(&caller.turn_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
        let (command, first_offset) = row.ok_or_else(TalosError::authorization_denied)?;
        let agent_protocol::AgentExecutionCommand::Run { params } =
            crate::execution::decode(&command)?
        else {
            return Err(TalosError::authorization_denied());
        };
        if params.input.role != talos_agent_api::AgentMessageRole::User
            || params.delivery_input.is_some()
        {
            return Err(TalosError::authorization_denied());
        }
        let Some((
            action_id,
            UserActionResponse::SandboxApproval(SandboxApprovalDecision::AllowOnce),
        )) = params.user_action_response()
        else {
            return Err(TalosError::authorization_denied());
        };
        let row: Option<(i64, i64, i64)> = sqlx::query_as("SELECT generation, body_offset, body_bytes FROM agent_events WHERE session_id = ? AND turn_id = ? AND generation = (SELECT generation FROM sessions WHERE session_id = ?) AND event_offset < ? AND json_extract(settlement_json, '$.type') = 'waitingForInput' ORDER BY event_offset DESC LIMIT 1")
            .bind(&caller.session_id).bind(&caller.turn_id).bind(&caller.session_id).bind(first_offset).fetch_optional(&mut **tx).await.map_err(database_error)?;
        let (generation, offset, bytes) = row.ok_or_else(TalosError::authorization_denied)?;
        let event = self
            .read_turn_event(
                &caller.session_id,
                generation as u64,
                RecordRange { offset, bytes },
            )
            .await?;
        let AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) =
            event.payload
        else {
            return Err(TalosError::authorization_denied());
        };
        let input = match &request.input {
            WorkerDeliveryInput::Text { text } => SessionSendInput::Text { text: text.clone() },
            WorkerDeliveryInput::Forward {
                source_turn,
                message_id,
            } => SessionSendInput::Forward {
                turn: source_turn.clone(),
                message_id: message_id.clone(),
            },
        };
        let UserActionParams::SandboxApproval(approval) = action.params else {
            return Err(TalosError::authorization_denied());
        };
        if action.action_id != action_id
            || action.call_id != *call_id
            || approval.tool_name != "session"
            || approval.reason != SandboxApprovalReason::SessionCommunication
            || approval.presentation
                != (SandboxApprovalPresentation::SessionSend {
                    session_id: request.target_session_id.clone(),
                    input,
                })
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(())
    }

    /// Persist the exact proposal before yielding the existing external approval interaction.
    pub async fn prepare_session_send_confirmation(
        &self,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<String> {
        validation::validate_request_shape(request)?;
        let _caller_gate = self.confirmation_read_gates(request).await?;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        sqlx::query("UPDATE sessions SET generation = generation WHERE session_id = ?")
            .bind(&request.target_session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        self.verify_send_in_tx(&mut tx, request).await?;
        let binding = self.confirmation_binding(&mut tx, request).await?;
        let key = validation::delivery_request_key(&request.requester)?;
        let old: Option<(String, String)> = sqlx::query_as(
            "SELECT token, binding_json FROM session_tool_approvals WHERE request_key = ?",
        )
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database_error)?;
        let token = match old {
            Some((token, old_binding)) if old_binding == binding => token,
            Some(_) => return Err(crate::execution::conflict()),
            None => {
                let token = uuid::Uuid::new_v4().to_string();
                sqlx::query("INSERT INTO session_tool_approvals(request_key, token, binding_json) VALUES (?, ?, ?)")
                    .bind(key).bind(&token).bind(binding).execute(&mut *tx).await.map_err(database_error)?;
                token
            }
        };
        tx.commit().await.map_err(database_error)?;
        Ok(token)
    }

    async fn confirmation_binding(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<String> {
        let target = validation::validate_primary_session(
            tx,
            &request.target_session_id,
            request.requester.user_id(),
        )
        .await?;
        let WorkerDeliveryRequester::Tool { caller, .. } = &request.requester else {
            return Err(TalosError::authorization_denied());
        };
        let caller_info = validation::validate_primary_session(
            tx,
            &caller.session_id,
            request.requester.user_id(),
        )
        .await?;
        let boundary = validation::resolve_authorization_boundary(
            tx,
            &request.target_session_id,
            target.generation,
            request.authorization_boundary,
        )
        .await?;
        let content = self.resolve_delivery_content(tx, request).await?;
        let mut fingerprint_request = request.clone();
        fingerprint_request.authorization_boundary = None;
        let content_hash = format!(
            "{:x}",
            Sha256::digest(
                encode(&(
                    content.forward_source_generation,
                    content.author_source,
                    match request.input {
                        WorkerDeliveryInput::Forward { .. } => Some(content.message_id),
                        WorkerDeliveryInput::Text { .. } => None,
                    },
                    content.text
                ))?
                .as_bytes()
            )
        );
        encode(&ConfirmationBinding {
            request_hash: validation::delivery_request_fingerprint(&fingerprint_request)?,
            target_generation: target.generation,
            caller_generation: caller_info.generation,
            event_offset: boundary,
            content_hash,
        })
    }

    pub(super) async fn consume_tool_confirmation(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        request: &WorkerDeliveryReservationRequest,
        token: &str,
    ) -> TalosResult<()> {
        self.verify_send_in_tx(tx, request).await?;
        self.verify_committed_approval(tx, request).await?;
        let binding = self.confirmation_binding(tx, request).await?;
        let row: Option<(String, Option<String>)> = sqlx::query_as("SELECT binding_json, consumed_delivery_id FROM session_tool_approvals WHERE request_key = ? AND token = ?")
            .bind(validation::delivery_request_key(&request.requester)?).bind(token).fetch_optional(&mut **tx).await.map_err(database_error)?;
        match row {
            Some((saved, None)) if saved == binding => Ok(()),
            _ => Err(TalosError::authorization_denied()),
        }
    }
}

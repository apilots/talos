//! Delivery payload resolution and visible forward message extraction.

use agent_protocol::{AgentSessionContext, MAX_EXECUTION_EVENT_BYTES};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentAssistantTextPhase, AgentEventPayload, AgentMessage, AgentMessageBlockContent,
    AgentMessageRole, AgentMessageStatus,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::AgentUserContent;

use super::types::{
    ResolvedContent, WorkerDeliveryAuthor, WorkerDeliveryInput, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest,
};
use super::validation::{text_too_large, validate_primary_session};
use crate::execution::{database_error, turn::RecordRange, WorkerExecutionStore};

impl WorkerExecutionStore {
    pub(super) async fn resolve_delivery_content(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        request: &WorkerDeliveryReservationRequest,
    ) -> TalosResult<ResolvedContent> {
        let user_id = request.requester.user_id();
        match &request.input {
            WorkerDeliveryInput::Text { text } => {
                let author = match &request.requester {
                    WorkerDeliveryRequester::Client { user_id, .. } => WorkerDeliveryAuthor::User {
                        user_id: user_id.clone(),
                    },
                    WorkerDeliveryRequester::Tool { caller, .. } => WorkerDeliveryAuthor::Agent {
                        agent_id: caller.agent_id.clone(),
                    },
                };
                Ok(ResolvedContent {
                    input_kind: "text",
                    message_id: uuid::Uuid::new_v4().to_string(),
                    author,
                    text: text.clone(),
                    forward_source_session_id: None,
                    forward_source_turn_id: None,
                    forward_source_generation: None,
                })
            }
            WorkerDeliveryInput::Forward {
                source_turn,
                message_id,
            } => {
                let source = validate_primary_session(tx, &source_turn.session_id, user_id).await?;
                let turn_finished: bool = sqlx::query_scalar(
                    "SELECT EXISTS(
                        SELECT 1 FROM agent_events
                        WHERE session_id = ? AND generation = ? AND turn_id = ?
                          AND json_extract(settlement_json, '$.type') = 'finished'
                    )",
                )
                .bind(&source_turn.session_id)
                .bind(source.generation as i64)
                .bind(&source_turn.turn_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(database_error)?;
                if !turn_finished {
                    return Err(TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Forwarded Turn is not completed or does not exist.",
                    ));
                }
                let range: Option<(i64, i64)> = sqlx::query_as(
                    "SELECT body_offset, body_bytes
                     FROM agent_events
                     WHERE session_id = ? AND generation = ? AND turn_id = ?
                       AND event_kind = 'messageCompleted' AND message_id = ?
                     ORDER BY event_offset DESC LIMIT 1",
                )
                .bind(&source_turn.session_id)
                .bind(source.generation as i64)
                .bind(&source_turn.turn_id)
                .bind(message_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(database_error)?;
                let (offset, bytes) = range.ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Forwarded message does not exist in completed Turn.",
                    )
                })?;
                if bytes > MAX_EXECUTION_EVENT_BYTES as i64 {
                    return Err(TalosError::new(
                        ErrorCode::ContextWindowExceeded,
                        "Forwarded message exceeds the bounded execution event limit.",
                    ));
                }
                let event = self
                    .read_turn_event(
                        &source_turn.session_id,
                        source.generation,
                        RecordRange { offset, bytes },
                    )
                    .await?;
                let AgentEventPayload::MessageCompleted(message) = event.payload else {
                    return Err(TalosError::internal(
                        "Worker message index references another record kind.",
                    ));
                };
                let (author, text) = extract_forward_visible_message(
                    &message,
                    &source.binding,
                    &source_turn.turn_id,
                    message_id,
                )?;
                Ok(ResolvedContent {
                    input_kind: "forward",
                    message_id: message.message_id,
                    author,
                    text,
                    forward_source_session_id: Some(source_turn.session_id.clone()),
                    forward_source_turn_id: Some(source_turn.turn_id.clone()),
                    forward_source_generation: Some(source.generation),
                })
            }
        }
    }
}

fn extract_forward_visible_message(
    message: &AgentMessage,
    source_binding: &AgentSessionContext,
    expected_turn_id: &str,
    expected_message_id: &str,
) -> TalosResult<(WorkerDeliveryAuthor, String)> {
    if message.message_id != expected_message_id
        || message.turn_id != expected_turn_id
        || message.status != AgentMessageStatus::Completed
    {
        return Err(TalosError::new(
            ErrorCode::ResourceNotFound,
            "Forwarded message is not completed.",
        ));
    }
    let author = match message.role {
        AgentMessageRole::User => WorkerDeliveryAuthor::User {
            user_id: source_binding.workspace.user_id.clone(),
        },
        AgentMessageRole::Agent => WorkerDeliveryAuthor::Agent {
            agent_id: source_binding.agent_id.clone(),
        },
        AgentMessageRole::Tool | AgentMessageRole::System => {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Private messages cannot be forwarded.",
            ));
        }
    };
    let mut text = String::new();
    for block in &message.blocks {
        let part = match (message.role, &block.content) {
            (
                AgentMessageRole::User,
                AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }),
            ) => text,
            (AgentMessageRole::Agent, AgentMessageBlockContent::AssistantText(content))
                if content.phase != AgentAssistantTextPhase::Pending =>
            {
                &content.text
            }
            _ => continue,
        };
        text.push_str(part);
    }
    if text.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Private or empty messages cannot be forwarded.",
        ));
    }
    if text_too_large(&text)? {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Forwarded message text exceeds the bounded delivery limit.",
        ));
    }
    Ok((author, text))
}

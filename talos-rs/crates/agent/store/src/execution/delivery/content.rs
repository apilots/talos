//! Delivery payload resolution and visible forward message extraction.

use agent_protocol::{AgentExecutionCommand, AgentSessionContext, MAX_EXECUTION_EVENT_BYTES};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentAssistantTextPhase, AgentEventPayload, AgentMessage, AgentMessageBlockContent,
    AgentMessageRole, AgentMessageStatus,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::AgentUserContent;

use super::types::{
    DeliveryAuthorSource, ResolvedContent, StoredDeliveryAuthor, WorkerDeliveryAuthor,
    WorkerDeliveryInput, WorkerDeliveryPreparedContext, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest, WorkerDeliveryTargetInfo,
};
use super::validation::{text_too_large, validate_primary_session};
use crate::execution::{database_error, decode, turn::RecordRange, WorkerExecutionStore};

const LATEST_CONTEXT_SQL: &str = "SELECT request_json FROM turn_admissions
    WHERE session_id = ? AND generation = ?
      AND json_extract(request_json, '$.type') IN ('run', 'compaction')
    ORDER BY first_offset DESC LIMIT 1";

impl WorkerExecutionStore {
    /// Load minimal target info for a delivery owned by `user_id` before locking Session ownership.
    pub async fn delivery_target_info(
        &self,
        delivery_id: &str,
        user_id: &str,
    ) -> TalosResult<WorkerDeliveryTargetInfo> {
        if user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        if delivery_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Delivery ID cannot be empty.",
            ));
        }
        type Row = (String, String, i64, Option<String>);
        let row: Option<Row> = sqlx::query_as(
            "SELECT d.user_id, d.target_session_id, d.target_generation, s.binding_json
             FROM live_deliveries d
             LEFT JOIN sessions s ON s.session_id = d.target_session_id
             WHERE d.delivery_id = ?",
        )
        .bind(delivery_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let (owner_user_id, target_session_id, target_generation, binding_json) =
            row.ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Session delivery reservation does not exist.",
                )
            })?;
        if owner_user_id != user_id {
            return Err(TalosError::authorization_denied());
        }
        let target_binding = binding_json.as_deref().map(decode).transpose()?;
        let target_generation = u64::try_from(target_generation)
            .map_err(|_| TalosError::internal("Worker delivery generation is negative."))?;
        Ok(WorkerDeliveryTargetInfo {
            target_session_id,
            target_generation,
            target_binding,
        })
    }

    /// Read the latest admitted Run/Compaction context on `session_id` at `generation`.
    pub async fn latest_session_prepared_context(
        &self,
        session_id: &str,
        generation: u64,
    ) -> TalosResult<Option<WorkerDeliveryPreparedContext>> {
        let request_json: Option<String> = sqlx::query_scalar(LATEST_CONTEXT_SQL)
            .bind(session_id)
            .bind(generation as i64)
            .fetch_optional(&self.pool)
            .await
            .map_err(database_error)?;
        prepared_context_from_request(request_json)
    }

    pub(in crate::execution) async fn latest_session_prepared_context_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        session_id: &str,
        generation: u64,
    ) -> TalosResult<Option<WorkerDeliveryPreparedContext>> {
        let request = sqlx::query_scalar(LATEST_CONTEXT_SQL)
            .bind(session_id)
            .bind(generation as i64)
            .fetch_optional(&mut **tx)
            .await
            .map_err(database_error)?;
        prepared_context_from_request(request)
    }
}

fn prepared_context_from_request(
    request_json: Option<String>,
) -> TalosResult<Option<WorkerDeliveryPreparedContext>> {
    let Some(request_json) = request_json else {
        return Ok(None);
    };
    let command: AgentExecutionCommand = decode(&request_json)?;
    let context = match command {
        AgentExecutionCommand::Run { params } => params.context,
        AgentExecutionCommand::Compaction { context } => *context,
        AgentExecutionCommand::Input { .. } => return Ok(None),
    };
    Ok(Some(WorkerDeliveryPreparedContext {
        history_cursor: None,
        project_id: context.project_id,
        working_directory: context.working_directory,
        environment: context.environment,
        model: context.model,
        model_selection: context.model_selection,
        permission_mode: context.permission_mode,
    }))
}

pub(super) struct LoadedForwardSource {
    pub author_source: Option<DeliveryAuthorSource>,
    pub message_id: String,
    pub author: WorkerDeliveryAuthor,
    pub text: String,
    pub generation: u64,
}

impl WorkerExecutionStore {
    pub(super) async fn load_forward_source_in_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        user_id: &str,
        source_session_id: &str,
        source_turn_id: &str,
        message_id: &str,
        expected_generation: Option<u64>,
    ) -> TalosResult<LoadedForwardSource> {
        let source = validate_primary_session(tx, source_session_id, user_id).await?;
        if let Some(expected_gen) = expected_generation {
            if source.generation != expected_gen {
                return Err(TalosError::new(
                    ErrorCode::EventCursorExpired,
                    "Forwarded Session history generation changed.",
                ));
            }
        }
        let turn_finished: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM agent_events
                WHERE session_id = ? AND generation = ? AND turn_id = ?
                  AND json_extract(settlement_json, '$.type') = 'finished'
            )",
        )
        .bind(source_session_id)
        .bind(source.generation as i64)
        .bind(source_turn_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if !turn_finished {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Forwarded Turn is not completed or does not exist.",
            ));
        }
        // Rechecks store the original identity, while external references must name
        // the exact indexed message. Only trusted admission can bridge the two.
        let delivery = trusted_forward_delivery_in_tx(
            tx,
            &source.binding,
            source.generation,
            source_turn_id,
            message_id,
            expected_generation.map(|_| message_id),
        )
        .await?;
        let reference_id = delivery
            .as_ref()
            .map_or(message_id, |delivery| delivery.delivery_id.as_str());
        let range: Option<(i64, i64)> = sqlx::query_as(
            "SELECT body_offset, body_bytes
             FROM agent_events
             WHERE session_id = ? AND generation = ? AND turn_id = ?
               AND event_kind = 'messageCompleted' AND message_id = ?
             ORDER BY event_offset DESC LIMIT 1",
        )
        .bind(source_session_id)
        .bind(source.generation as i64)
        .bind(source_turn_id)
        .bind(reference_id)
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
                source_session_id,
                source.generation,
                RecordRange { offset, bytes },
            )
            .await?;
        let AgentEventPayload::MessageCompleted(message) = event.payload else {
            return Err(TalosError::internal(
                "Worker message index references another record kind.",
            ));
        };
        let (mut author, text) = extract_forward_visible_message(
            &message,
            &source.binding,
            source_turn_id,
            reference_id,
        )?;
        let mut original_message_id = message.message_id.clone();
        let mut author_source = Some(DeliveryAuthorSource {
            turn: talos_agent_api::AgentTurnRef::new(source_session_id, source_turn_id),
            generation: source.generation,
        });
        if let Some(delivery) = delivery {
            if message != delivery.input {
                return Err(TalosError::authorization_denied());
            }
            let stored_author: StoredDeliveryAuthor = decode(&delivery.author_json)?;
            author_source = stored_author
                .source(
                    delivery.forward_source_session_id.as_deref(),
                    delivery.forward_source_turn_id.as_deref(),
                    delivery.forward_source_generation,
                )?
                .or(author_source);
            if let Some(origin) = &author_source {
                let original =
                    validate_primary_session(tx, &origin.turn.session_id, user_id).await?;
                if original.generation != origin.generation {
                    return Err(TalosError::new(
                        ErrorCode::EventCursorExpired,
                        "Original message history generation changed.",
                    ));
                }
            }
            original_message_id = delivery.message_id;
            author = stored_author.author;
        }
        Ok(LoadedForwardSource {
            author_source,
            message_id: original_message_id,
            author,
            text,
            generation: source.generation,
        })
    }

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
                    author_source: None,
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
                let loaded = self
                    .load_forward_source_in_tx(
                        tx,
                        user_id,
                        &source_turn.session_id,
                        &source_turn.turn_id,
                        message_id,
                        None,
                    )
                    .await?;
                Ok(ResolvedContent {
                    author_source: loaded.author_source,
                    input_kind: "forward",
                    message_id: loaded.message_id,
                    author: loaded.author,
                    text: loaded.text,
                    forward_source_session_id: Some(source_turn.session_id.clone()),
                    forward_source_turn_id: Some(source_turn.turn_id.clone()),
                    forward_source_generation: Some(loaded.generation),
                })
            }
        }
    }
}

pub(super) fn extract_forward_visible_message(
    message: &AgentMessage,
    source_binding: &AgentSessionContext,
    expected_turn_id: &str,
    expected_message_id: &str,
) -> TalosResult<(WorkerDeliveryAuthor, String)> {
    if message.message_id != expected_message_id || message.turn_id != expected_turn_id {
        return Err(TalosError::internal(
            "Worker message index references another message.",
        ));
    }
    if message.status != AgentMessageStatus::Completed {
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

// Only a matching committed admission and receipt can attribute a delivered input.
// Other visible messages in the same Turn retain their ordinary identity and author.
#[derive(sqlx::FromRow)]
struct ForwardAdmission {
    delivery_id: String,
    target_session_id: String,
    target_generation: i64,
    admitted_turn_id: String,
    user_id: String,
    author_json: String,
    message_id: String,
    forward_source_session_id: Option<String>,
    forward_source_turn_id: Option<String>,
    forward_source_generation: Option<i64>,
    #[sqlx(json)]
    input: AgentMessage,
}

async fn trusted_forward_delivery_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    binding: &AgentSessionContext,
    generation: u64,
    turn_id: &str,
    reference_id: &str,
    original_message_id: Option<&str>,
) -> TalosResult<Option<ForwardAdmission>> {
    let admission: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT input_id, request_json, first_offset FROM turn_admissions
         WHERE session_id = ? AND generation = ? AND turn_id = ?
           AND (json_extract(request_json, '$.params.delivery_input') = ?
                OR EXISTS (
                    SELECT 1 FROM live_deliveries d
                    WHERE d.delivery_id = json_extract(request_json, '$.params.delivery_input')
                      AND d.message_id = ?
                ))",
    )
    .bind(&binding.session_id)
    .bind(generation as i64)
    .bind(turn_id)
    .bind(reference_id)
    .bind(original_message_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let Some((input_id, request_json, first_offset)) = admission else {
        // Never downgrade a mismatched delivery to ordinary user content.
        let claimed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM turn_admissions WHERE delivery_id = ?)",
        )
        .bind(reference_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if claimed {
            return Err(TalosError::authorization_denied());
        }
        return Ok(None);
    };
    let command: AgentExecutionCommand = decode(&request_json)?;
    let copied = input_id == format!("fork-history:{first_offset}");
    if !copied && input_id != crate::execution::command_key(&command)? {
        return Err(TalosError::authorization_denied());
    }
    let AgentExecutionCommand::Run { params } = command else {
        return Err(TalosError::authorization_denied());
    };
    let delivery_id = params
        .delivery_input
        .as_deref()
        .ok_or_else(TalosError::authorization_denied)?;
    let row: ForwardAdmission = sqlx::query_as(
        "SELECT d.*, json_extract(a.request_json, '$.params.input') AS input
         FROM live_deliveries d JOIN turn_admissions a ON a.delivery_id = d.delivery_id
         WHERE d.delivery_id = ? AND d.status = 'admitted'",
    )
    .bind(delivery_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?
    .ok_or_else(TalosError::authorization_denied)?;
    if copied {
        // A copied receipt is evidence only when this is a direct Fork of its
        // target and the original committed admission still matches exactly.
        let parent: Option<String> =
            sqlx::query_scalar("SELECT forked_from_session_id FROM sessions WHERE session_id = ?")
                .bind(&binding.session_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(database_error)?;
        if parent.as_deref() != Some(row.target_session_id.as_str()) {
            return Err(TalosError::authorization_denied());
        }
        let original = validate_primary_session(tx, &row.target_session_id, &row.user_id).await?;
        if original.generation as i64 != row.target_generation {
            return Err(TalosError::authorization_denied());
        }
        let admission: Option<(String, String)> = sqlx::query_as(
            "SELECT input_id, request_json FROM turn_admissions
             WHERE session_id = ? AND generation = ? AND turn_id = ?
               AND json_extract(request_json, '$.params.delivery_input') = ?",
        )
        .bind(&row.target_session_id)
        .bind(row.target_generation)
        .bind(turn_id)
        .bind(&row.delivery_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database_error)?;
        let Some((key, json)) = admission else {
            return Err(TalosError::authorization_denied());
        };
        let mut restored = params.clone();
        restored.context.session = original.binding.clone();
        let command = AgentExecutionCommand::Run { params: restored };
        if key != crate::execution::command_key(&command)?
            || decode::<AgentExecutionCommand>(&json)? != command
        {
            return Err(TalosError::authorization_denied());
        }
    } else {
        if row.target_session_id != binding.session_id || row.target_generation != generation as i64
        {
            return Err(TalosError::authorization_denied());
        }
    }
    if row.user_id != binding.workspace.user_id
        || row.admitted_turn_id != turn_id
        || params.input != row.input
        || params.input.message_id != delivery_id
    {
        return Err(TalosError::authorization_denied());
    }
    Ok(Some(row))
}

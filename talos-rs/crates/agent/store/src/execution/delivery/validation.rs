//! Request validation, scope checks, and replay revalidation for deliveries.

use agent_protocol::{AgentSessionContext, MAX_EXECUTION_EVENT_BYTES};
use sha2::{Digest, Sha256};
use sqlx::{Sqlite, Transaction};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::SessionTreeIdentity;

use super::types::{
    DeliveryDedupKey, DeliveryFingerprint, StoredDeliveryAuthor, StoredReceiptRow,
    ValidatedPrimarySession, WorkerDeliveryCausalOrigin, WorkerDeliveryInput,
    WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
};
use crate::execution::{conflict, database_error, decode, encode, session_list};

const FINGERPRINT_VERSION: u8 = 1;
pub(super) const MAX_DELIVERY_TEXT_BYTES: usize = MAX_EXECUTION_EVENT_BYTES - 16 * 1024;

pub(super) fn validate_request_shape(
    request: &WorkerDeliveryReservationRequest,
) -> TalosResult<()> {
    if request.requester.user_id().trim().is_empty() {
        return Err(TalosError::authorization_denied());
    }
    if request.target_session_id.trim().is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Target Session ID cannot be empty.",
        ));
    }
    match &request.requester {
        WorkerDeliveryRequester::Client {
            client_request_id, ..
        } => {
            if client_request_id.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Client request ID cannot be empty.",
                ));
            }
        }
        WorkerDeliveryRequester::Tool {
            caller,
            call_id,
            causal_origin,
            ..
        } => {
            if caller.session_id.trim().is_empty()
                || caller.turn_id.trim().is_empty()
                || caller.agent_id.trim().is_empty()
            {
                return Err(TalosError::authorization_denied());
            }
            if call_id.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Tool call ID cannot be empty.",
                ));
            }
            if caller.session_id == request.target_session_id {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Cannot send a delivery to the calling Session itself.",
                ));
            }
            if let WorkerDeliveryCausalOrigin::FollowUp { parent_delivery_id } = causal_origin {
                if parent_delivery_id.trim().is_empty() {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Parent delivery ID cannot be empty.",
                    ));
                }
            }
        }
    }
    match &request.input {
        WorkerDeliveryInput::Text { text } => {
            if text.trim().is_empty() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Delivery text cannot be empty.",
                ));
            }
            if text_too_large(text)? {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Delivery text exceeds the bounded delivery limit.",
                ));
            }
        }
        WorkerDeliveryInput::Forward {
            source_turn,
            message_id,
        } => {
            if source_turn.session_id.trim().is_empty()
                || source_turn.turn_id.trim().is_empty()
                || message_id.trim().is_empty()
            {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Forwarded message reference fields cannot be empty.",
                ));
            }
        }
    }
    if request
        .authorization_boundary
        .is_some_and(|boundary| boundary.event_offset < 0)
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Authorization boundary sequence cannot be negative.",
        ));
    }
    Ok(())
}

pub(super) fn delivery_request_key(requester: &WorkerDeliveryRequester) -> TalosResult<String> {
    let key = match requester {
        WorkerDeliveryRequester::Client {
            user_id,
            client_request_id,
        } => DeliveryDedupKey::Client {
            user_id,
            client_request_id,
        },
        WorkerDeliveryRequester::Tool {
            user_id,
            caller,
            call_id,
            ..
        } => DeliveryDedupKey::Tool {
            user_id,
            caller_session_id: &caller.session_id,
            caller_turn_id: &caller.turn_id,
            call_id,
        },
    };
    encode(&key)
}

pub(super) fn delivery_request_fingerprint(
    request: &WorkerDeliveryReservationRequest,
) -> TalosResult<String> {
    let canonical = DeliveryFingerprint {
        version: FINGERPRINT_VERSION,
        requester: &request.requester,
        target_session_id: &request.target_session_id,
        input: &request.input,
        authorization_boundary: request.authorization_boundary,
    };
    let bytes = serde_json::to_vec(&canonical).map_err(|error| {
        TalosError::internal_with_source("Encode Worker delivery fingerprint.", error)
    })?;
    let digest = Sha256::digest(bytes);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) async fn validate_primary_session(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    user_id: &str,
) -> TalosResult<ValidatedPrimarySession> {
    let row: Option<(String, i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT binding_json, generation, retired, active_turn_id
         FROM sessions
         WHERE session_id = ?",
    )
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let (binding_json, generation, retired, active_turn_id) =
        row.ok_or_else(TalosError::authorization_denied)?;
    if retired != 0 {
        return Err(TalosError::authorization_denied());
    }
    let binding: AgentSessionContext = decode(&binding_json)?;
    if binding.session_id != session_id || binding.workspace.user_id != user_id {
        return Err(TalosError::authorization_denied());
    }
    let scope =
        session_list::resolve_session_scope(&mut **tx, session_id, &binding_json, generation, None)
            .await?;
    if !matches!(
        scope.map(|s| s.tree_identity),
        Some(SessionTreeIdentity::Primary)
    ) {
        return Err(TalosError::authorization_denied());
    }
    let generation = u64::try_from(generation)
        .map_err(|_| TalosError::internal("Worker execution Session generation is negative."))?;
    Ok(ValidatedPrimarySession {
        binding,
        generation,
        active_turn_id,
    })
}

pub(super) async fn resolve_authorization_boundary(
    tx: &mut Transaction<'_, Sqlite>,
    target_session_id: &str,
    target_generation: u64,
    requested: Option<super::WorkerDeliveryBoundary>,
) -> TalosResult<i64> {
    let target_max_offset: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(event_offset), 0)
         FROM agent_events
         WHERE session_id = ? AND generation = ?",
    )
    .bind(target_session_id)
    .bind(target_generation as i64)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    match requested {
        Some(boundary) if boundary.target_generation != target_generation => Err(conflict()),
        Some(boundary) if boundary.event_offset > target_max_offset => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Authorization boundary exceeds target Session history.",
        )),
        Some(boundary) => Ok(boundary.event_offset),
        None => Ok(target_max_offset),
    }
}

pub(super) async fn revalidate_replay_scope(
    tx: &mut Transaction<'_, Sqlite>,
    request: &WorkerDeliveryReservationRequest,
    existing: &StoredReceiptRow,
) -> TalosResult<()> {
    let user_id = request.requester.user_id();
    let target = validate_primary_session(tx, &request.target_session_id, user_id).await?;
    // Committed inputs can still be acknowledged after source clear. Recheck ownership.
    let pending = existing.admitted_turn_id.is_none();
    if pending && target.generation as i64 != existing.target_generation {
        return Err(conflict());
    }
    if let WorkerDeliveryRequester::Tool { caller, .. } = &request.requester {
        // On replay, the caller Turn may have ended, so active_turn_id is not required.
        let caller_session = validate_primary_session(tx, &caller.session_id, user_id).await?;
        if caller_session.binding.agent_id != caller.agent_id {
            return Err(TalosError::authorization_denied());
        }
        if pending && Some(caller_session.generation as i64) != existing.caller_generation {
            return Err(conflict());
        }
    }
    if let WorkerDeliveryInput::Forward {
        source_turn,
        message_id,
    } = &request.input
    {
        let source = validate_primary_session(tx, &source_turn.session_id, user_id).await?;
        let author: StoredDeliveryAuthor = decode(&existing.author_json)?;
        if let Some(origin) = author.author_source {
            let original = validate_primary_session(tx, &origin.turn.session_id, user_id).await?;
            if pending && original.generation != origin.generation {
                return Err(conflict());
            }
        }
        if !pending {
            return Ok(());
        }
        if Some(source.generation as i64) != existing.forward_source_generation {
            return Err(conflict());
        }
        let still_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM agent_events
                WHERE session_id = ? AND generation = ? AND turn_id = ?
                  AND json_extract(settlement_json, '$.type') = 'finished'
            ) AND EXISTS(
                SELECT 1 FROM agent_events
                WHERE session_id = ? AND generation = ? AND turn_id = ?
                  AND event_kind = 'messageCompleted' AND message_id = ?
            )",
        )
        .bind(&source_turn.session_id)
        .bind(source.generation as i64)
        .bind(&source_turn.turn_id)
        .bind(&source_turn.session_id)
        .bind(source.generation as i64)
        .bind(&source_turn.turn_id)
        .bind(message_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(database_error)?;
        if !still_exists {
            return Err(conflict());
        }
    }
    Ok(())
}

pub(super) fn text_too_large(text: &str) -> TalosResult<bool> {
    Ok(text.len() > MAX_DELIVERY_TEXT_BYTES || encode(&text)?.len() > MAX_DELIVERY_TEXT_BYTES)
}

pub(super) fn digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

pub(super) fn delivery_id(key: &str, target: &str, generation: u64) -> TalosResult<String> {
    let hash = Sha256::digest(encode(&("session-delivery-v1", key, target, generation))?);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    Ok(uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string())
}

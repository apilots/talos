//! Canonical delivery command/message verification and in-transaction rechecks.

use std::sync::Arc;

use agent_protocol::{AgentRunParams, AgentSessionContext};
use sqlx::{Sqlite, Transaction};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentUserContent,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard};

use super::types::{StoredDeliveryAdmissionRow, WorkerDeliveryAuthor};
use super::validation::validate_primary_session;
use crate::execution::{conflict, database_error, decode, turn::RecordRange, WorkerExecutionStore};

pub(in crate::execution) fn canonical_delivery_message(
    delivery_id: &str,
    turn_id: &str,
    text: &str,
    prepared_at: i64,
) -> AgentMessage {
    AgentMessage {
        message_id: delivery_id.to_owned(),
        turn_id: turn_id.to_owned(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("{delivery_id}_block_0"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: text.to_owned(),
            }),
            started_at: prepared_at,
            completed_at: Some(prepared_at),
        }],
        created_at: prepared_at,
        completed_at: Some(prepared_at),
    }
}

pub(in crate::execution) fn verify_prepared_run_params(
    params: &AgentRunParams,
    row: &StoredDeliveryAdmissionRow,
    target_binding: &AgentSessionContext,
) -> TalosResult<()> {
    params.validate()?;
    let prepared = row
        .to_prepared_submission(target_binding.clone())?
        .ok_or_else(conflict)?;
    if prepared.input_id != row.delivery_id {
        return Err(conflict());
    }
    if params.input.message_id != prepared.input_id {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session delivery input identity does not match the reserved delivery.",
        ));
    }
    if let [block] = params.input.blocks.as_slice() {
        if let AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) =
            &block.content
        {
            if *text != row.message_text {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Session delivery input text does not match the reserved delivery.",
                ));
            }
        }
    }
    if *params != prepared.canonical_run_params() {
        return Err(conflict());
    }
    Ok(())
}

pub(in crate::execution) async fn has_cancellation_after_in_tx(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    generation: u64,
    after_event_seq: i64,
) -> TalosResult<bool> {
    let mut cursor = after_event_seq;
    loop {
        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT event_offset, body_offset, body_bytes
             FROM agent_events
             WHERE session_id = ?
               AND generation = ?
               AND event_offset > ?
               AND json_extract(settlement_json, '$.type') = 'finished'
               AND COALESCE(event_kind, '') <> 'turnCompleted'
             ORDER BY event_offset ASC
             LIMIT 256",
        )
        .bind(session_id)
        .bind(generation as i64)
        .bind(cursor)
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
        if rows.is_empty() {
            return Ok(false);
        }
        cursor = rows.last().expect("non-empty batch").0;
        let ranges = rows
            .into_iter()
            .map(|(_, offset, bytes)| RecordRange { offset, bytes })
            .collect();
        let events = store
            .read_turn_events(session_id, generation, ranges)
            .await?;
        if events.into_iter().any(|event| {
            matches!(
                event.payload,
                AgentEventPayload::TurnFailed(failed) if failed.error.code == ErrorCode::Cancelled
            )
        }) {
            return Ok(true);
        }
    }
}

pub(in crate::execution) async fn verify_caller_scope_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
) -> TalosResult<bool> {
    if row.requester_kind != "tool" {
        return Ok(true);
    }
    let Some(caller_sid) = row.caller_session_id.as_deref() else {
        return Ok(false);
    };
    let Some(caller_agent) = row.caller_agent_id.as_deref() else {
        return Ok(false);
    };
    let caller = match validate_primary_session(tx, caller_sid, &row.user_id).await {
        Ok(caller) => caller,
        Err(error) if error.is_code(ErrorCode::PermissionDenied) => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(caller.binding.agent_id == caller_agent
        && Some(caller.generation as i64) == row.caller_generation)
}

pub(in crate::execution) async fn verify_forward_source_in_tx(
    store: &WorkerExecutionStore,
    tx: &mut Transaction<'_, Sqlite>,
    row: &StoredDeliveryAdmissionRow,
) -> TalosResult<bool> {
    if row.input_kind != "forward" {
        return Ok(true);
    }
    let (Some(fwd_sid), Some(fwd_tid), Some(fwd_gen)) = (
        row.forward_source_session_id.as_deref(),
        row.forward_source_turn_id.as_deref(),
        row.forward_source_generation,
    ) else {
        return Err(TalosError::internal(
            "Worker forward delivery source metadata is incomplete.",
        ));
    };
    let fwd_gen = u64::try_from(fwd_gen)
        .map_err(|_| TalosError::internal("Worker forward delivery generation is negative."))?;
    let loaded = match store
        .load_forward_source_in_tx(
            tx,
            &row.user_id,
            fwd_sid,
            fwd_tid,
            &row.message_id,
            Some(fwd_gen),
        )
        .await
    {
        Ok(loaded) => loaded,
        Err(error) if is_definitive_forward_unavailability(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    let expected_author: WorkerDeliveryAuthor = decode(&row.author_json)?;
    Ok(loaded.message_id == row.message_id
        && loaded.author == expected_author
        && loaded.text == row.message_text)
}

fn is_definitive_forward_unavailability(error: &TalosError) -> bool {
    error.is_code(ErrorCode::PermissionDenied)
        || error.is_code(ErrorCode::ResourceNotFound)
        || error.is_code(ErrorCode::EventCursorExpired)
        || error.is_code(ErrorCode::InvalidRequest)
}

impl WorkerExecutionStore {
    pub(in crate::execution) async fn delivery_forward_source_session(
        &self,
        delivery_id: &str,
    ) -> TalosResult<Option<String>> {
        sqlx::query_scalar(
            "SELECT forward_source_session_id FROM session_deliveries WHERE delivery_id = ?",
        )
        .bind(delivery_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)
        .map(Option::flatten)
    }

    pub(in crate::execution) async fn acquire_sorted_read_gates(
        &self,
        first: &str,
        second: Option<&str>,
    ) -> TalosResult<Vec<OwnedRwLockReadGuard<()>>> {
        let mut ids = vec![first];
        if let Some(second) = second.filter(|id| *id != first) {
            ids.push(second);
        }
        ids.sort_unstable();
        let mut guards = Vec::with_capacity(ids.len());
        for id in ids {
            guards.push(self.session_gate(id)?.read_owned().await);
        }
        Ok(guards)
    }

    pub(in crate::execution) async fn acquire_admit_gates(
        &self,
        target_session_id: &str,
        forward_source_session_id: Option<&str>,
    ) -> TalosResult<(
        Arc<OwnedRwLockWriteGuard<()>>,
        Option<OwnedRwLockReadGuard<()>>,
    )> {
        match forward_source_session_id.filter(|src| *src != target_session_id) {
            Some(src) if src < target_session_id => {
                let fwd = self.session_gate(src)?.read_owned().await;
                let target = Arc::new(self.session_gate(target_session_id)?.write_owned().await);
                Ok((target, Some(fwd)))
            }
            Some(src) => {
                let target = Arc::new(self.session_gate(target_session_id)?.write_owned().await);
                let fwd = self.session_gate(src)?.read_owned().await;
                Ok((target, Some(fwd)))
            }
            None => {
                let target = Arc::new(self.session_gate(target_session_id)?.write_owned().await);
                Ok((target, None))
            }
        }
    }
}

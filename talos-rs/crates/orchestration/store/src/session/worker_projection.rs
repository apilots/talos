//! Consume a contiguous Worker page once. Only unacknowledged accounting survives delivery.
use super::{AgentEventRecord, DatabaseSessionStore};
use agent_protocol::{
    AgentCommittedEvent, AgentExecutionSettlement, AgentSessionEventCursor,
    AgentSessionEventsResult,
};
use talos_agent_api::AgentEventPayload;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::StorageTransaction;

use crate::sqlite_helpers::{encode_json, StorageRowExt, StorageTxQueryExt};

#[path = "worker_projection_metadata.rs"]
mod metadata;

pub struct WorkerProjectionParams {
    pub execution_node_id: String,
    pub session_id: String,
    pub after_cursor: Option<AgentSessionEventCursor>,
    pub page: AgentSessionEventsResult,
}

#[derive(Debug, PartialEq)]
pub struct WorkerProjectionCommit {
    pub events: Vec<AgentEventRecord>,
    #[cfg(any(test, feature = "test-support"))]
    pub active_turn: Option<super::AgentActiveTurnRecord>,
    pub cursor: AgentSessionEventCursor,
}

pub struct WorkerSettlementRecord {
    pub execution_purpose: agent_protocol::AgentExecutionPurpose,
    pub cursor: AgentSessionEventCursor,
    pub identity: talos_agent_api::AgentTurnRef,
    pub occurred_at: i64,
    pub waiting: bool,
    pub stop_reason: Option<talos_agent_api::AgentStopReason>,
    pub usage: talos_types::TokenUsage,
    pub memory_usage: Vec<agent_protocol::AgentMemoryModelUsage>,
    pub registration_warning: Option<talos_types::AutomationMode>,
    pub execution_model: Option<talos_types::ModelRef>,
}

pub(super) async fn cursor(
    store: &DatabaseSessionStore,
    session_id: &str,
) -> TalosResult<Option<AgentSessionEventCursor>> {
    let rows=store.storage.query("SELECT history_generation, delivered_offset AS worker_offset FROM sessions WHERE session_key=? AND delivered_offset>0", &[session_id]).await?;
    rows.first()
        .map(|row| {
            Ok(AgentSessionEventCursor {
                session_id: session_id.into(),
                generation: row
                    .get_i64("history_generation")
                    .and_then(|n| n.try_into().ok())
                    .ok_or_else(corrupt)?,
                offset: row.get_i64("worker_offset").ok_or_else(corrupt)?,
            })
        })
        .transpose()
}

pub(super) async fn project(
    store: &DatabaseSessionStore,
    params: WorkerProjectionParams,
) -> TalosResult<WorkerProjectionCommit> {
    params
        .page
        .validate(&params.session_id, params.after_cursor.as_ref())?;
    if params.page.events.is_empty()
        && !params.page.has_more
        && params.after_cursor.as_ref() == Some(&params.page.next_cursor)
    {
        // An unchanged source still receives identical ownership/generation
        // checks, but local replay must not wait on a concurrent Sync writer.
        let mut snapshot = store.storage.begin_read_transaction().await?;
        let (generation, current, _) = projection_state(snapshot.as_mut(), &params).await?;

        snapshot.commit().await?;
        return Ok(WorkerProjectionCommit {
            events: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            active_turn: None,
            cursor: AgentSessionEventCursor {
                session_id: params.session_id,
                generation,
                offset: current,
            },
        });
    }
    let mut tx = store.storage.begin_transaction().await?;
    let (generation, current, fork_cutoff) = projection_state(tx.as_mut(), &params).await?;
    let mut output = Vec::new();
    let mut dream_ready = 0;
    for fact in params.page.events {
        if fact.cursor.offset <= current {
            continue;
        }
        if fact.cursor.offset > fork_cutoff {
            metadata::project(tx.as_mut(), &fact).await?;
            if let Some(settlement) = &fact.settlement {
                if matches!(settlement, AgentExecutionSettlement::Finished { .. })
                    && fact.execution_purpose == agent_protocol::AgentExecutionPurpose::Turn
                {
                    dream_ready = fact.cursor.offset;
                }
                record_settlement(tx.as_mut(), &fact, settlement).await?;
            }
        }
        output.push(AgentEventRecord {
            event_seq: fact.cursor.offset,
            persisted_at: fact.event.occurred_at,
            event: fact.event,
        });
    }
    let offset = current.max(params.page.next_cursor.offset);
    tx.execute("UPDATE sessions SET delivered_offset=?, dream_ready_offset=MAX(dream_ready_offset,CAST(? AS INTEGER)) WHERE session_key=?", &[&offset.to_string(),&dream_ready.to_string(),&params.session_id]).await?;
    tx.commit().await?;
    Ok(WorkerProjectionCommit {
        events: output,
        #[cfg(any(test, feature = "test-support"))]
        active_turn: None,
        cursor: AgentSessionEventCursor {
            session_id: params.session_id,
            generation,
            offset,
        },
    })
}

async fn record_settlement(
    tx: &mut dyn StorageTransaction,
    fact: &AgentCommittedEvent,
    settlement: &AgentExecutionSettlement,
) -> TalosResult<()> {
    let (kind, usage, memory, warning) = match settlement {
        AgentExecutionSettlement::WaitingForInput { metrics } => {
            ("waitingForInput", &metrics.usage, None, None)
        }
        AgentExecutionSettlement::Finished {
            metrics,
            memory_usage,
            missing_registration,
        } => (
            "finished",
            &metrics.usage,
            Some(memory_usage).filter(|v| !v.is_empty()),
            missing_registration.as_ref(),
        ),
    };
    let reason = match &fact.event.payload {
        AgentEventPayload::TurnCompleted(outcome) => Some(outcome.stop_reason),
        _ => None,
    };
    tx.execute("INSERT INTO settlement_receipts(session_id,history_generation,worker_offset,turn_id,occurred_at,execution_purpose,execution_model_json,stop_reason,settlement_kind,usage_json,memory_usage_json,registration_warning)
        VALUES(?,?,?,?,?,?,NULLIF(?,'null'),json_extract(?,'$'),?,?,NULLIF(?,'null'),NULLIF(?,'null'))",
        &[&fact.cursor.session_id,&fact.cursor.generation.to_string(),&fact.cursor.offset.to_string(),&fact.event.identity.turn_id,&fact.event.occurred_at.to_string(),
        &encode_json(&fact.execution_purpose,PROJECTION_LABEL)?,&encode_json(&fact.execution_model,PROJECTION_LABEL)?,&encode_json(&reason,PROJECTION_LABEL)?,kind,&encode_json(usage,PROJECTION_LABEL)?,&encode_json(&memory,PROJECTION_LABEL)?,&encode_json(&warning,PROJECTION_LABEL)?]).await?;
    Ok(())
}

async fn projection_state(
    tx: &mut dyn StorageTransaction,
    params: &WorkerProjectionParams,
) -> TalosResult<(u64, i64, i64)> {
    let sessions = tx
        .query(
            "SELECT execution_node_id, history_generation, delivered_offset, fork_copied_through FROM sessions WHERE session_key=?",
            &[&params.session_id],
        )
        .await?;
    let session = sessions
        .first()
        .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "Session is unavailable"))?;
    if session.get_string("execution_node_id").as_deref() != Some(&params.execution_node_id) {
        return Err(TalosError::new(
            ErrorCode::PermissionDenied,
            "Worker events do not belong to this Session binding",
        ));
    }
    let generation = session
        .get_i64("history_generation")
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(corrupt)?;
    if generation != params.page.next_cursor.generation {
        return Err(TalosError::new(
            ErrorCode::EventCursorExpired,
            "Worker events belong to another Session history generation",
        ));
    }
    let current = session.get_i64("delivered_offset").ok_or_else(corrupt)?;
    let requested = params.after_cursor.as_ref().map_or(0, |c| c.offset);
    if requested > current {
        return Err(conflict(
            "Worker event page starts beyond the committed product cursor",
        ));
    }
    let fork_cutoff = if generation == 0 {
        session.get_i64("fork_copied_through").ok_or_else(corrupt)?
    } else {
        0
    };
    Ok((generation, current, fork_cutoff))
}

pub(super) async fn pending(
    store: &DatabaseSessionStore,
    session_id: &str,
) -> TalosResult<Vec<WorkerSettlementRecord>> {
    let rows = store.storage.query(
        "SELECT history_generation,worker_offset,turn_id,occurred_at,execution_purpose,
                execution_model_json,stop_reason,settlement_kind,usage_json,memory_usage_json,
                registration_warning
         FROM settlement_receipts
         WHERE session_id=?
           AND history_generation=(SELECT history_generation FROM sessions WHERE session_key=settlement_receipts.session_id)
         ORDER BY worker_offset LIMIT 256",
        &[session_id],
    ).await?;
    rows.iter()
        .map(|row| {
            Ok(WorkerSettlementRecord {
                execution_purpose: row.json_col("execution_purpose", PROJECTION_LABEL)?,
                cursor: AgentSessionEventCursor {
                    session_id: session_id.into(),
                    generation: row.req_u64("history_generation", PROJECTION_CORRUPT)?,
                    offset: row.req_i64("worker_offset", PROJECTION_CORRUPT)?,
                },
                identity: talos_agent_api::AgentTurnRef::new(
                    session_id,
                    row.req_str("turn_id", PROJECTION_CORRUPT)?,
                ),
                occurred_at: row.req_i64("occurred_at", PROJECTION_CORRUPT)?,
                waiting: row.req_str("settlement_kind", PROJECTION_CORRUPT)? == "waitingForInput",
                stop_reason: row.opt_enum_col("stop_reason", PROJECTION_LABEL)?,
                usage: row.json_col("usage_json", PROJECTION_LABEL)?,
                memory_usage: row
                    .opt_json_col("memory_usage_json", PROJECTION_LABEL)?
                    .unwrap_or_default(),
                registration_warning: row.opt_json_col("registration_warning", PROJECTION_LABEL)?,
                execution_model: row.opt_json_col("execution_model_json", PROJECTION_LABEL)?,
            })
        })
        .collect()
}

/// Destructive Session writes cannot remove a receipt before its business owner settles it.
pub(super) async fn ensure_settled(
    tx: &mut dyn StorageTransaction,
    session_ids: &[&str],
) -> TalosResult<()> {
    for ids in session_ids.chunks(256) {
        let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        if tx
            .exists(
                &format!(
                    "SELECT 1 FROM (
                SELECT session_id FROM settlement_receipts UNION ALL
                SELECT session_id FROM session_transfers WHERE kind IN ('timeline','automation')
            ) WHERE session_id IN ({placeholders}) LIMIT 1"
                ),
                ids,
            )
            .await?
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session transfer and settlement must finish before clearing or deleting its history.",
            ));
        }
    }
    Ok(())
}

pub(super) const PROJECTION_LABEL: &str = "Worker delivery receipt";
const PROJECTION_CORRUPT: &str = "Worker delivery receipt is invalid";
fn corrupt() -> TalosError {
    TalosError::internal(PROJECTION_CORRUPT)
}
fn conflict(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::Conflict, message)
}

#[cfg(test)]
#[path = "worker_projection_tests.rs"]
mod tests;

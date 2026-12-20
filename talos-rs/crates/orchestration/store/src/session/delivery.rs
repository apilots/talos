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

mod admission;

pub struct DeliveryParams {
    pub execution_node_id: String,
    pub session_id: String,
    pub after_cursor: Option<AgentSessionEventCursor>,
    pub page: AgentSessionEventsResult,
}

#[derive(Debug, PartialEq)]
pub struct DeliveryCommit {
    pub events: Vec<AgentEventRecord>,
    #[cfg(any(test, feature = "test-support"))]
    pub active_turn: Option<talos_agent_api::TimelineActiveTurn>,
    pub cursor: AgentSessionEventCursor,
}

pub struct SettlementReceipt {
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

pub(super) async fn commit(
    store: &DatabaseSessionStore,
    params: DeliveryParams,
) -> TalosResult<DeliveryCommit> {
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
        let (generation, current, _) = delivery_state(snapshot.as_mut(), &params).await?;

        snapshot.commit().await?;
        return Ok(DeliveryCommit {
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
    let (generation, current, fork_cutoff) = delivery_state(tx.as_mut(), &params).await?;
    let mut output = Vec::new();
    for fact in params.page.events {
        if fact.cursor.offset <= current {
            continue;
        }
        // Match Worker display accounting, including inherited Fork history.
        // The user input and its terminal event can arrive on separate pages.
        let identity = &fact.event.identity;
        match &fact.event.payload {
            AgentEventPayload::MessageCompleted(message)
                if message.role == talos_agent_api::AgentMessageRole::User =>
            {
                tx.execute(
                    "INSERT INTO profile_message_usage(session_id,turn_id,messages)
                     VALUES(?,?,0) ON CONFLICT DO NOTHING",
                    &[&params.session_id, &identity.turn_id],
                )
                .await?;
            }
            AgentEventPayload::TurnCompleted(_)
                if matches!(
                    fact.settlement,
                    Some(AgentExecutionSettlement::Finished { .. })
                ) =>
            {
                tx.execute(
                    "UPDATE profile_message_usage SET messages=2 WHERE session_id=? AND turn_id=?",
                    &[&params.session_id, &identity.turn_id],
                )
                .await?;
            }
            _ => {}
        }
        if fact.cursor.offset > fork_cutoff {
            admission::complete(tx.as_mut(), &fact).await?;
            if let Some(settlement) = &fact.settlement {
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
    tx.execute(
        "UPDATE sessions SET delivered_offset=? WHERE session_key=?",
        &[&offset.to_string(), &params.session_id],
    )
    .await?;
    tx.commit().await?;
    Ok(DeliveryCommit {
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
        &encode_json(&fact.execution_purpose,RECEIPT_LABEL)?,&encode_json(&fact.execution_model,RECEIPT_LABEL)?,&encode_json(&reason,RECEIPT_LABEL)?,kind,&encode_json(usage,RECEIPT_LABEL)?,&encode_json(&memory,RECEIPT_LABEL)?,&encode_json(&warning,RECEIPT_LABEL)?]).await?;
    Ok(())
}

async fn delivery_state(
    tx: &mut dyn StorageTransaction,
    params: &DeliveryParams,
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
) -> TalosResult<Vec<SettlementReceipt>> {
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
            Ok(SettlementReceipt {
                execution_purpose: row.json_col("execution_purpose", RECEIPT_LABEL)?,
                cursor: AgentSessionEventCursor {
                    session_id: session_id.into(),
                    generation: row.req_u64("history_generation", INVALID_RECEIPT)?,
                    offset: row.req_i64("worker_offset", INVALID_RECEIPT)?,
                },
                identity: talos_agent_api::AgentTurnRef::new(
                    session_id,
                    row.req_str("turn_id", INVALID_RECEIPT)?,
                ),
                occurred_at: row.req_i64("occurred_at", INVALID_RECEIPT)?,
                waiting: row.req_str("settlement_kind", INVALID_RECEIPT)? == "waitingForInput",
                stop_reason: row.opt_enum_col("stop_reason", RECEIPT_LABEL)?,
                usage: row.json_col("usage_json", RECEIPT_LABEL)?,
                memory_usage: row
                    .opt_json_col("memory_usage_json", RECEIPT_LABEL)?
                    .unwrap_or_default(),
                registration_warning: row.opt_json_col("registration_warning", RECEIPT_LABEL)?,
                execution_model: row.opt_json_col("execution_model_json", RECEIPT_LABEL)?,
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
                    "SELECT 1 FROM settlement_receipts WHERE session_id IN ({placeholders}) LIMIT 1"
                ),
                ids,
            )
            .await?
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session settlement must finish before clearing or deleting its history.",
            ));
        }
    }
    Ok(())
}

pub(super) const RECEIPT_LABEL: &str = "Worker delivery receipt";
const INVALID_RECEIPT: &str = "Worker delivery receipt is invalid";
fn corrupt() -> TalosError {
    TalosError::internal(INVALID_RECEIPT)
}
fn conflict(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::Conflict, message)
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;

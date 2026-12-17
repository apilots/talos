//! Product projections of committed Worker facts, with one transactional source cursor.
use super::agent_execution::{
    record::{
        load_active_turn, parse_event_record, write_event, PreservedEventPosition,
        VISIBLE_EVENT_COLUMNS,
    },
    settlement::{update_compacted_session, update_completed_turn_session},
};
use super::{AgentActiveTurnRecord, AgentEventRecord, DatabaseSessionStore};
use agent_protocol::{
    AgentCommittedEvent, AgentExecutionSettlement, AgentSessionEventCursor,
    AgentSessionEventsResult,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use talos_agent_api::{AgentEventPayload, AgentMessageRole};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::StorageTransaction;

use crate::sqlite_helpers::{encode_json, opt_encode_json, StorageRowExt, StorageTxQueryExt};

#[path = "worker_projection_metadata.rs"]
mod metadata;

#[path = "worker_projection_rebuild.rs"]
mod rebuild;
pub(super) use rebuild::{begin_rebuild, finish_rebuild, stage_rebuild};
pub use rebuild::{WorkerProjectionRebuildParams, WorkerProjectionRebuildResult};

pub struct WorkerProjectionParams {
    pub execution_node_id: String,
    pub session_id: String,
    pub after_cursor: Option<AgentSessionEventCursor>,
    pub page: AgentSessionEventsResult,
}

#[derive(Debug, PartialEq)]
pub struct WorkerProjectionCommit {
    pub events: Vec<AgentEventRecord>,
    pub delivery_message_ids: BTreeSet<String>,
    pub queue_ack_message_ids: Vec<String>,
    pub active_turn: Option<AgentActiveTurnRecord>,
    pub cursor: AgentSessionEventCursor,
}

pub struct WorkerSettlementRecord {
    pub execution_purpose: agent_protocol::AgentExecutionPurpose,
    pub cursor: AgentSessionEventCursor,
    pub record: AgentEventRecord,
    pub settlement: AgentExecutionSettlement,
    pub command: Option<agent_protocol::AgentCommandIdentity>,
    pub execution_model: Option<talos_types::ModelRef>,
}

pub(super) async fn cursor(
    store: &DatabaseSessionStore,
    session_id: &str,
) -> TalosResult<Option<AgentSessionEventCursor>> {
    let rows = store.storage.query("SELECT history_generation, worker_offset FROM worker_projection_cursors WHERE session_id=?", &[session_id]).await?;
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
    validate(&params)?;
    if params.page.events.is_empty()
        && !params.page.has_more
        && params.after_cursor.as_ref() == Some(&params.page.next_cursor)
    {
        // An unchanged source still receives identical ownership/generation
        // checks, but local replay must not wait on a concurrent Sync writer.
        let mut snapshot = store.storage.begin_read_transaction().await?;
        let (generation, current, _) = projection_state(snapshot.as_mut(), &params).await?;
        let active_turn = load_active_turn(snapshot.as_mut(), &params.session_id).await?;
        snapshot.commit().await?;
        return Ok(WorkerProjectionCommit {
            events: Vec::new(),
            delivery_message_ids: BTreeSet::new(),
            queue_ack_message_ids: Vec::new(),
            active_turn,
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
    let mut delivery_message_ids = BTreeSet::new();
    let mut queue_ack_message_ids = Vec::new();
    for fact in &params.page.events {
        let previous = tx.query("SELECT product_event_seq,event_fingerprint,settlement_json,command_json,execution_model_json,execution_purpose FROM worker_event_projection WHERE session_id=? AND history_generation=? AND worker_offset=?", &[&params.session_id, &generation.to_string(), &fact.cursor.offset.to_string()]).await?;
        if let Some(row) = previous.first() {
            validate_replayed_fact(tx.as_mut(), row, fact).await?;
            continue;
        }
        if fact.cursor.offset <= current {
            return Err(conflict(
                "Worker source mapping has a gap before the product cursor",
            ));
        }
        let imported = fact.cursor.offset <= fork_cutoff;
        let event = project_event(
            tx.as_mut(),
            fact,
            /*preserved_position*/ None,
            imported,
        )
        .await?;
        if imported {
            metadata::restore(tx.as_mut(), fact).await?;
        } else {
            metadata::project(tx.as_mut(), fact, &event).await?;
        }
        if let Some(delivery_id) = &fact.delivery_input {
            delivery_message_ids.insert(delivery_id.clone());
        } else if !imported {
            if let AgentEventPayload::MessageCompleted(message) = &event.event.payload {
                if message.role == AgentMessageRole::User {
                    queue_ack_message_ids.push(message.message_id.clone());
                }
            }
        }
        map_event(tx.as_mut(), fact, &event, imported).await?;
        output.push(event);
    }
    let offset = current.max(params.page.next_cursor.offset);
    tx.execute("INSERT INTO worker_projection_cursors(session_id,execution_node_id,history_generation,worker_offset) VALUES (?,?,?,?) ON CONFLICT(session_id) DO UPDATE SET worker_offset=excluded.worker_offset", &[&params.session_id,&params.execution_node_id,&generation.to_string(),&offset.to_string()]).await?;
    let active_turn = load_active_turn(tx.as_mut(), &params.session_id).await?;
    tx.commit().await?;
    Ok(WorkerProjectionCommit {
        events: output,
        delivery_message_ids,
        queue_ack_message_ids,
        active_turn,
        cursor: AgentSessionEventCursor {
            session_id: params.session_id,
            generation,
            offset,
        },
    })
}

async fn map_event(
    tx: &mut dyn StorageTransaction,
    fact: &AgentCommittedEvent,
    event: &AgentEventRecord,
    imported: bool,
) -> TalosResult<()> {
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(encode_json(fact, PROJECTION_LABEL)?.as_bytes())
    );
    let settlement = opt_encode_json(fact.settlement.as_ref(), PROJECTION_LABEL)?;
    let command = opt_encode_json(fact.command.as_ref(), PROJECTION_LABEL)?;
    let execution_model = opt_encode_json(fact.execution_model.as_ref(), PROJECTION_LABEL)?;
    let settlement_applied_at = if imported && fact.settlement.is_some() {
        event.persisted_at.to_string()
    } else {
        String::new()
    };
    tx.execute("INSERT INTO worker_event_projection(session_id,history_generation,worker_offset,product_event_seq,product_persisted_at,event_fingerprint,settlement_json,command_json,execution_model_json,execution_purpose,settlement_applied_at) VALUES (?,?,?,?,?,?,?,?,?,?,NULLIF(?,''))", &[&fact.cursor.session_id, &fact.cursor.generation.to_string(), &fact.cursor.offset.to_string(), &event.event_seq.to_string(), &event.persisted_at.to_string(), &fingerprint, settlement.as_deref().unwrap_or("null"), command.as_deref().unwrap_or("null"), execution_model.as_deref().unwrap_or("null"), &encode_json(&fact.execution_purpose, PROJECTION_LABEL)?,&settlement_applied_at]).await?;
    Ok(())
}

/// Waiting receipts compare public facts after private references leave the wire.
/// Other source envelopes retain their original immutable fingerprint, including
/// provenance that a product may later augment independently.
async fn validate_replayed_fact(
    tx: &mut dyn StorageTransaction,
    mapping: &talos_storage::Row,
    fact: &AgentCommittedEvent,
) -> TalosResult<()> {
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(encode_json(fact, PROJECTION_LABEL)?.as_bytes())
    );
    if mapping.get_string("event_fingerprint").as_deref() == Some(&fingerprint) {
        return Ok(());
    }
    if !matches!(fact.event.payload, AgentEventPayload::WaitingForInput(_)) {
        return Err(conflict("An already committed Worker event changed"));
    }
    if fact.command.is_some()
        || fact.automation_input.is_some()
        || fact.delivery_input.is_some()
        || fact.history_supplement.is_some()
    {
        return Err(conflict(
            "Waiting Worker facts cannot carry Input or terminal metadata",
        ));
    }
    let product_seq = mapping.req_i64("product_event_seq", PROJECTION_CORRUPT)?;
    let sql = format!("SELECT {VISIBLE_EVENT_COLUMNS} FROM agent_events WHERE event_seq=?");
    let record = tx
        .query_opt(&sql, &[&product_seq.to_string()])
        .await?
        .as_ref()
        .ok_or_else(corrupt)
        .and_then(parse_event_record)?;
    let saved = AgentCommittedEvent {
        cursor: fact.cursor.clone(),
        event: record.event,
        settlement: mapping
            .opt_json_col::<Option<AgentExecutionSettlement>>("settlement_json", PROJECTION_LABEL)?
            .flatten(),
        command: mapping
            .opt_json_col::<Option<agent_protocol::AgentCommandIdentity>>(
                "command_json",
                PROJECTION_LABEL,
            )?
            .flatten(),
        execution_model: mapping
            .opt_json_col::<Option<talos_types::ModelRef>>(
                "execution_model_json",
                PROJECTION_LABEL,
            )?
            .flatten(),
        execution_purpose: mapping.json_col("execution_purpose", PROJECTION_LABEL)?,
        history_supplement: None,
        automation_input: None,
        delivery_input: None,
    };
    if saved != *fact {
        return Err(conflict("An already committed Worker event changed"));
    }
    Ok(())
}

async fn projection_state(
    tx: &mut dyn StorageTransaction,
    params: &WorkerProjectionParams,
) -> TalosResult<(u64, i64, i64)> {
    let sessions = tx
        .query(
            "SELECT execution_node_id, history_generation, fork_copied_through FROM sessions WHERE session_key=?",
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
    let rows = tx.query("SELECT execution_node_id, history_generation, worker_offset FROM worker_projection_cursors WHERE session_id=?", &[&params.session_id]).await?;
    let current = match rows.first() {
        Some(row) => {
            if row.get_string("execution_node_id").as_deref() != Some(&params.execution_node_id)
                || row.get_i64("history_generation") != Some(generation as i64)
            {
                return Err(conflict(
                    "Product source cursor does not match the Worker binding",
                ));
            }
            row.get_i64("worker_offset").ok_or_else(corrupt)?
        }
        None => 0,
    };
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

async fn project_event(
    tx: &mut dyn StorageTransaction,
    fact: &AgentCommittedEvent,
    preserved_position: Option<PreservedEventPosition>,
    imported: bool,
) -> TalosResult<AgentEventRecord> {
    let event = &fact.event;
    let sql = format!("SELECT {VISIBLE_EVENT_COLUMNS} FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=?");
    let row = tx
        .query_opt(
            &sql,
            &[
                &event.identity.session_id,
                &event.identity.turn_id,
                &event.sequence.to_string(),
            ],
        )
        .await?;
    if let Some(row) = row {
        let previous = parse_event_record(&row)?;
        if previous.event != *event {
            return Err(conflict(
                "Product event differs from its authoritative Worker fact",
            ));
        }
        return Ok(previous);
    }
    // Both projection and rebuild validate this Session in the same transaction.
    // Its current generation excludes the orphan-history branch of the visibility view.
    let rows = tx
        .query(
            "SELECT sequence AS tail FROM committed_agent_events
             WHERE session_id=?1 AND history_generation=(
                 SELECT history_generation FROM sessions WHERE session_key=?1
             ) AND turn_id=?2
             ORDER BY sequence DESC LIMIT 1",
            &[&event.identity.session_id, &event.identity.turn_id],
        )
        .await?;
    let tail = rows
        .first()
        .and_then(|row| row.get_i64("tail"))
        .unwrap_or(0);
    if event.sequence != (tail as u64).saturating_add(1) {
        return Err(conflict("Worker Turn event sequence has a gap"));
    }
    let active = load_active_turn(tx, &event.identity.session_id).await?;
    if tail == 0 {
        if !matches!(event.payload, AgentEventPayload::TurnStarted(_)) || active.is_some() {
            return Err(conflict(
                "A Worker Turn must start after the previous Turn settles",
            ));
        }
    } else if active
        .as_ref()
        .is_none_or(|active| active.identity != event.identity)
    {
        return Err(conflict("Worker event does not match the active Turn"));
    }
    let record = write_event(tx, event, preserved_position).await?;
    if event.payload.is_terminal() {
        if let (
            AgentEventPayload::TurnCompleted(_),
            Some(AgentExecutionSettlement::Finished { metrics, .. }),
        ) = (&event.payload, &fact.settlement)
        {
            let mut metrics = metrics.clone();
            if imported {
                metrics.usage = Default::default();
            }
            if fact.execution_purpose == agent_protocol::AgentExecutionPurpose::Compaction {
                update_compacted_session(
                    tx,
                    &event.identity.session_id,
                    metrics,
                    event.occurred_at,
                )
                .await?;
            } else if active
                .as_ref()
                .is_some_and(|turn| turn.initial_message_id.is_some())
            {
                update_completed_turn_session(
                    tx,
                    &event.identity.session_id,
                    metrics,
                    event.occurred_at,
                )
                .await?;
            }
        }
        tx.execute(
            "DELETE FROM agent_active_turns WHERE session_id=? AND turn_id=?",
            &[&event.identity.session_id, &event.identity.turn_id],
        )
        .await?;
    } else {
        let state = if matches!(event.payload, AgentEventPayload::WaitingForInput(_)) {
            "waiting_for_input"
        } else {
            "running"
        };
        let message_id = match &event.payload {
            AgentEventPayload::MessageCompleted(message)
                if message.role == AgentMessageRole::User =>
            {
                message.message_id.as_str()
            }
            _ => "",
        };
        tx.execute("INSERT INTO agent_active_turns(session_id,turn_id,initial_message_id,state,last_event_seq,updated_at) VALUES (?,?,NULLIF(?,''),?,?,?) ON CONFLICT(session_id) DO UPDATE SET state=excluded.state,last_event_seq=excluded.last_event_seq,updated_at=excluded.updated_at,initial_message_id=COALESCE(agent_active_turns.initial_message_id,excluded.initial_message_id)", &[&event.identity.session_id,&event.identity.turn_id,message_id,state,&record.event_seq.to_string(),&record.persisted_at.to_string()]).await?;
    }
    Ok(record)
}

fn validate(params: &WorkerProjectionParams) -> TalosResult<()> {
    let last = &params.page.next_cursor;
    if last.session_id != params.session_id
        || last.offset < 0
        || params.page.events.len() > agent_protocol::MAX_EXECUTION_PAGE_EVENTS
    {
        return Err(conflict("Worker event page has an invalid source position"));
    }
    let mut offset = if let Some(after) = &params.after_cursor {
        if after.session_id != params.session_id
            || after.generation != last.generation
            || after.offset < 0
        {
            return Err(conflict(
                "Worker event page has a mismatched starting cursor",
            ));
        }
        after.offset
    } else {
        0
    };
    let mut bytes = 0usize;
    let mut turns_past_initial_message = std::collections::HashSet::new();
    for fact in &params.page.events {
        let size = encode_json(fact, PROJECTION_LABEL)?.len();
        bytes = bytes.saturating_add(size);
        if size > agent_protocol::MAX_EXECUTION_EVENT_BYTES
            || bytes > agent_protocol::MAX_EXECUTION_PAGE_BYTES
            || fact.cursor.session_id != params.session_id
            || fact.event.identity.session_id != params.session_id
            || fact.cursor.generation != last.generation
            || fact.cursor.offset <= offset
            || fact.event.sequence == 0
        {
            return Err(conflict(
                "Worker event page is oversized or not in source order",
            ));
        }
        if fact.automation_input.is_some() && fact.delivery_input.is_some() {
            return Err(conflict(
                "Worker event cannot carry both automation and delivery origins",
            ));
        }
        if let Some(delivery_id) = &fact.delivery_input {
            if fact.event.sequence < 2
                || turns_past_initial_message.contains(&fact.event.identity.turn_id)
                || delivery_id.trim().is_empty()
                || !matches!(
                    &fact.event.payload,
                    AgentEventPayload::MessageCompleted(message)
                        if message.role == AgentMessageRole::User
                            && message.message_id == *delivery_id
                )
            {
                return Err(conflict(
                    "Delivery provenance does not match the committed initial Input",
                ));
            }
        }
        if matches!(
            &fact.event.payload,
            AgentEventPayload::MessageCompleted(_) | AgentEventPayload::WaitingForInput(_)
        ) {
            turns_past_initial_message.insert(fact.event.identity.turn_id.clone());
        }
        match (&fact.event.payload, &fact.settlement) {
            (
                AgentEventPayload::WaitingForInput(_),
                Some(AgentExecutionSettlement::WaitingForInput { .. }),
            ) => {}
            (
                AgentEventPayload::TurnCompleted(_) | AgentEventPayload::TurnFailed(_),
                Some(AgentExecutionSettlement::Finished { .. }),
            ) => {}
            (
                AgentEventPayload::WaitingForInput(_)
                | AgentEventPayload::TurnCompleted(_)
                | AgentEventPayload::TurnFailed(_),
                _,
            ) => {
                return Err(conflict(
                    "Worker settlement metadata is missing or inconsistent",
                ))
            }
            (_, Some(_)) => return Err(conflict("Worker progress cannot carry a settlement")),
            (_, None) => {}
        }
        offset = fact.cursor.offset;
    }
    if offset != last.offset || (params.page.events.is_empty() && params.page.has_more) {
        return Err(conflict("Worker page cursor skips facts"));
    }
    Ok(())
}

pub(super) async fn pending(
    store: &DatabaseSessionStore,
    session_id: &str,
) -> TalosResult<Vec<WorkerSettlementRecord>> {
    let rows = store.storage.query("SELECT p.history_generation,p.worker_offset,p.settlement_json,p.execution_purpose,e.event_seq,e.session_id,e.turn_id,e.sequence,e.occurred_at,e.persisted_at,e.payload_json, (SELECT first.command_json FROM worker_event_projection first JOIN visible_agent_events input ON input.event_seq=first.product_event_seq WHERE first.session_id=p.session_id AND first.history_generation=p.history_generation AND input.turn_id=e.turn_id AND first.command_json <> 'null' ORDER BY first.worker_offset LIMIT 1) AS original_command, (SELECT first.execution_model_json FROM worker_event_projection first JOIN visible_agent_events input ON input.event_seq=first.product_event_seq WHERE first.session_id=p.session_id AND first.history_generation=p.history_generation AND input.turn_id=e.turn_id AND first.execution_model_json <> 'null' ORDER BY first.worker_offset LIMIT 1) AS original_model FROM worker_event_projection p JOIN visible_agent_events e ON e.event_seq=p.product_event_seq WHERE p.session_id=? AND p.history_generation=(SELECT history_generation FROM sessions WHERE session_key=p.session_id) AND p.settlement_json <> 'null' AND p.settlement_applied_at IS NULL ORDER BY p.worker_offset LIMIT 256", &[session_id]).await?;
    rows.iter()
        .map(|row| {
            Ok(WorkerSettlementRecord {
                execution_purpose: row.json_col("execution_purpose", PROJECTION_LABEL)?,
                cursor: AgentSessionEventCursor {
                    session_id: session_id.into(),
                    generation: row.req_u64("history_generation", PROJECTION_CORRUPT)?,
                    offset: row.req_i64("worker_offset", PROJECTION_CORRUPT)?,
                },
                record: parse_event_record(row)?,
                settlement: row.json_col("settlement_json", PROJECTION_LABEL)?,
                command: row.opt_json_col("original_command", PROJECTION_LABEL)?,
                execution_model: row.opt_json_col("original_model", PROJECTION_LABEL)?,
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
                &format!("SELECT 1 FROM worker_event_projection WHERE session_id IN ({placeholders}) AND settlement_json <> 'null' AND settlement_applied_at IS NULL LIMIT 1"),
                ids,
            )
            .await?
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Session product settlement must finish before clearing or deleting its history.",
            ));
        }
    }
    Ok(())
}

pub(super) const PROJECTION_LABEL: &str = "Worker product projection";
const PROJECTION_CORRUPT: &str = "Worker product projection is invalid";
fn corrupt() -> TalosError {
    TalosError::internal(PROJECTION_CORRUPT)
}
fn conflict(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::Conflict, message)
}

#[cfg(test)]
#[path = "worker_projection_tests.rs"]
mod tests;

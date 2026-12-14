//! Product notices share the append-only log, not Agent lifecycle ownership.

use talos_agent_api::{AgentTurnRef, TimelineEventPayload, TimelineSystemNotice};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::Row;

use super::{record::parse_event_record, TimelineEventRecord};
use crate::session::DatabaseSessionStore;

/// Load one bounded batch without per-Turn round trips or unbounded SQL parameters.
pub(super) async fn list(
    store: &DatabaseSessionStore,
    identities: &[AgentTurnRef],
    through_event_seq: i64,
) -> TalosResult<Vec<TimelineEventRecord>> {
    const MAX_TURNS: usize = 1_000;
    const MAX_NOTICES_PER_TURN: usize = 1_024;
    if identities.is_empty() {
        return Ok(Vec::new());
    }
    if identities.len() > MAX_TURNS {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "A notice batch cannot exceed 1,000 Turns.",
        ));
    }
    let requested = serde_json::to_string(identities).map_err(|error| {
        TalosError::internal_with_source("Could not encode notice query identities.", error)
    })?;
    let limit = (MAX_NOTICES_PER_TURN + 1).to_string();
    let rows = store
        .storage
        .query(
            r#"SELECT * FROM (
                SELECT event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json, ROW_NUMBER() OVER (
                    PARTITION BY session_id, turn_id ORDER BY event_seq
                ) AS notice_position
                FROM visible_agent_events
                WHERE (session_id, turn_id) IN (
                    SELECT json_extract(value, '$.sessionId'), json_extract(value, '$.turnId')
                    FROM json_each(?)
                ) AND sequence IS NULL AND event_seq <= ?
            ) WHERE notice_position <= ? ORDER BY event_seq ASC"#,
            &[&requested, &through_event_seq.to_string(), &limit],
        )
        .await?;
    // SQL returns at most one overflow marker per Turn, even for corrupt oversized history.
    if rows.iter().any(|row| {
        row.get_i64("notice_position")
            .is_some_and(|position| position > MAX_NOTICES_PER_TURN as i64)
    }) {
        return Err(TalosError::internal(
            "The Turn notice history exceeds the supported limit.",
        ));
    }
    rows.iter().map(parse).collect()
}

pub(super) async fn unadmitted_placements(
    store: &DatabaseSessionStore,
    session_id: &str,
    after_event_seq: i64,
    through_event_seq: i64,
    high_water: i64,
) -> TalosResult<Vec<TimelineEventRecord>> {
    const MAX_NOTICES: usize = 10_000;
    let rows = store.storage.query(
        "SELECT n.event_seq, n.session_id, n.turn_id, n.sequence, n.occurred_at, n.persisted_at, n.payload_json
         FROM visible_agent_events n
         WHERE n.session_id = ?1 AND n.event_seq > ?2 AND n.event_seq <= ?3
           AND n.sequence IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM visible_agent_events a WHERE a.session_id = n.session_id
               AND a.turn_id = n.turn_id AND a.sequence = 1 AND a.event_seq <= ?4
           )
         ORDER BY n.event_seq LIMIT ?5",
        &[session_id, &after_event_seq.to_string(), &through_event_seq.to_string(), &high_water.to_string(),
          &(MAX_NOTICES + 1).to_string()],
    ).await?;
    if rows.len() > MAX_NOTICES {
        return Err(TalosError::internal(
            "The placement notice history exceeds the supported limit.",
        ));
    }
    rows.iter().map(parse).collect()
}

pub(super) async fn append(
    store: &DatabaseSessionStore,
    notice: TimelineSystemNotice,
) -> TalosResult<TimelineEventRecord> {
    let persisted_at = chrono::Utc::now().timestamp().to_string();
    let occurred_at = notice.occurred_at.to_string();
    // Existence and insertion share one statement, including concurrent Session deletion.
    let mut transaction = store.storage.begin_transaction().await?;
    let stage = match &notice.notice.content {
        talos_agent_api::SystemNoticeContent::GitPlacement(placement) => {
            Some(match placement.status {
                talos_agent_api::GitPlacementStatus::Started => "started",
                talos_agent_api::GitPlacementStatus::Succeeded { .. }
                | talos_agent_api::GitPlacementStatus::Failed { .. } => "finished",
            })
        }
        talos_agent_api::SystemNoticeContent::Text(_)
        | talos_agent_api::SystemNoticeContent::Error(_)
        | talos_agent_api::SystemNoticeContent::PromptWarning(_)
        | talos_agent_api::SystemNoticeContent::SwarmCard(_) => None,
    };
    let allow_unadmitted = stage.is_some()
        || matches!(
            notice.notice.content,
            talos_agent_api::SystemNoticeContent::SwarmCard(_)
        );
    if let Some(stage) = stage {
        let query = "SELECT event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json
            FROM visible_agent_events WHERE session_id = ?1 AND turn_id = ?2 AND placement_stage = ?3";
        let existing = transaction
            .query(
                query,
                &[&notice.identity.session_id, &notice.identity.turn_id, stage],
            )
            .await?;
        if let Some(entry) = existing.first() {
            let entry = parse(entry)?;
            transaction.commit().await?;
            return Ok(entry);
        }
    }
    let raw = serde_json::to_string(&notice.notice).map_err(|error| {
        TalosError::internal_with_source("Could not encode the session notice.", error)
    })?;
    let unadmitted_flag = if allow_unadmitted { "1" } else { "" };
    let rows = transaction.query(
        "INSERT INTO agent_events (session_id, turn_id, sequence, occurred_at, persisted_at, payload_json, history_generation, placement_stage)
         SELECT session_key, ?2, NULL, ?3, ?4, ?5, history_generation, NULLIF(?6, '') FROM sessions WHERE session_key = ?1
         AND (?7 <> '' OR EXISTS (
            SELECT 1 FROM visible_agent_events WHERE session_id = ?1 AND turn_id = ?2 AND sequence IS NOT NULL
         ))
         RETURNING event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json",
        &[&notice.identity.session_id, &notice.identity.turn_id, &occurred_at, &persisted_at, &raw, stage.unwrap_or_default(), unadmitted_flag],
    ).await?;
    let result = rows
        .first()
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                if stage.is_some() {
                    "The placement Session no longer exists."
                } else if allow_unadmitted {
                    "The notice target Session no longer exists."
                } else {
                    "The notice target Turn no longer exists."
                },
            )
        })
        .and_then(parse)?;
    transaction.commit().await?;
    Ok(result)
}

/// A replay can repeat a warning on the same receipt, even after a restart.
pub(super) async fn append_settlement_warning(
    store: &DatabaseSessionStore,
    fact: &crate::session::WorkerSettlementRecord,
    warning: talos_agent_api::AgentSystemNotice,
) -> TalosResult<Option<TimelineEventRecord>> {
    let raw = crate::sqlite_helpers::encode_json(&warning, "Worker settlement warning")?;
    let cursor = &fact.cursor;
    let rows = store.storage.query(
        "INSERT INTO agent_events(session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation,settlement_worker_offset)
         SELECT e.session_id,e.turn_id,NULL,e.occurred_at,?4,?5,e.history_generation,p.worker_offset
         FROM worker_event_projection p JOIN visible_agent_events e ON e.event_seq=p.product_event_seq
         WHERE p.session_id=?1 AND p.history_generation=?2 AND p.worker_offset=?3
           AND p.settlement_applied_at IS NULL AND p.settlement_json <> 'null'
         ON CONFLICT(session_id,history_generation,settlement_worker_offset,payload_json)
           WHERE settlement_worker_offset IS NOT NULL DO NOTHING
         RETURNING event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json",
        &[&cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string(), &chrono::Utc::now().timestamp().to_string(), &raw],
    ).await?;
    rows.first().map(parse).transpose()
}

/// The existing receipt is the idempotency key; no separate notice registry is needed.
pub(super) async fn complete_worker_settlement(
    store: &DatabaseSessionStore,
    cursor: &agent_protocol::AgentSessionEventCursor,
    notice: TimelineSystemNotice,
) -> TalosResult<Option<TimelineEventRecord>> {
    if cursor.session_id != notice.identity.session_id {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "The notice belongs to another Session.",
        ));
    }
    let mut transaction = store.storage.begin_transaction().await?;
    let receipt = transaction.query(
        "SELECT e.turn_id FROM worker_event_projection p
         JOIN visible_agent_events e ON e.event_seq=p.product_event_seq
         JOIN sessions s ON s.session_key=p.session_id AND s.history_generation=p.history_generation
         WHERE p.session_id=? AND p.history_generation=? AND p.worker_offset=? AND p.settlement_json <> 'null'",
        &[&cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string()],
    ).await?;
    let receipt = receipt.first().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ResourceNotFound,
            "The settlement receipt is unavailable.",
        )
    })?;
    if receipt.get_string("turn_id").as_deref() != Some(&notice.identity.turn_id) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "The notice belongs to another Turn.",
        ));
    }
    let now = chrono::Utc::now().timestamp().to_string();
    let claimed = transaction.query(
        "UPDATE worker_event_projection SET settlement_applied_at=?1
         WHERE session_id=?2 AND history_generation=?3 AND worker_offset=?4
           AND settlement_json <> 'null' AND settlement_applied_at IS NULL
           AND history_generation=(SELECT history_generation FROM sessions WHERE session_key=?2)
           AND EXISTS (SELECT 1 FROM visible_agent_events e WHERE e.event_seq=product_event_seq AND e.session_id=?2 AND e.turn_id=?5)
         RETURNING product_event_seq",
        &[&now, &cursor.session_id, &cursor.generation.to_string(), &cursor.offset.to_string(), &notice.identity.turn_id],
    ).await?;
    if claimed.is_empty() {
        transaction.commit().await?;
        return Ok(None);
    }
    let raw = serde_json::to_string(&notice.notice).map_err(|error| {
        TalosError::internal_with_source("Could not encode the settlement notice.", error)
    })?;
    let rows = transaction.query(
        "INSERT INTO agent_events(session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation)
         VALUES(?,?,NULL,?,?,?,?) RETURNING event_seq,session_id,turn_id,sequence,occurred_at,persisted_at,payload_json",
        &[&notice.identity.session_id, &notice.identity.turn_id, &notice.occurred_at.to_string(), &now, &raw, &cursor.generation.to_string()],
    ).await?;
    let record = rows
        .first()
        .ok_or_else(|| TalosError::internal("The settlement notice was not committed."))
        .and_then(parse)?;
    transaction.commit().await?;
    Ok(Some(record))
}

pub(crate) fn parse(row: &Row) -> TalosResult<TimelineEventRecord> {
    if row.get_i64("sequence").is_some() {
        return parse_event_record(row).map(Into::into);
    }
    let missing = || TalosError::internal("The stored session notice is incomplete.");
    let raw = row.get_string("payload_json").ok_or_else(missing)?;
    Ok(TimelineEventRecord {
        event_seq: row.get_i64("event_seq").ok_or_else(missing)?,
        persisted_at: row.get_i64("persisted_at").ok_or_else(missing)?,
        event: TimelineEventPayload::SystemNotice(TimelineSystemNotice {
            identity: talos_agent_api::AgentTurnRef::new(
                row.get_string("session_id").ok_or_else(missing)?,
                row.get_string("turn_id").ok_or_else(missing)?,
            ),
            occurred_at: row.get_i64("occurred_at").ok_or_else(missing)?,
            notice: serde_json::from_str(&raw).map_err(|error| {
                TalosError::internal_with_source(
                    "Could not decode the stored session notice.",
                    error,
                )
            })?,
        }),
    })
}

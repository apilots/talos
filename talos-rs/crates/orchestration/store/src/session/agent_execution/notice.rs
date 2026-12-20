//! Product notices share the append-only log, not Agent lifecycle ownership.

use talos_agent_api::{AgentTurnRef, TimelineEventPayload, TimelineSystemNotice};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::Row;

use super::{record::parse_event_record, record::VISIBLE_EVENT_COLUMNS, TimelineEventRecord};
use crate::session::DatabaseSessionStore;
use crate::sqlite_helpers::{decode_json, encode_json, StorageRowExt, StorageTxQueryExt};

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
    let requested = encode_json(identities, "notice query identities")?;
    let limit = (MAX_NOTICES_PER_TURN + 1).to_string();
    let sql = format!(
        "SELECT * FROM (
            SELECT {VISIBLE_EVENT_COLUMNS}, ROW_NUMBER() OVER (
                PARTITION BY session_id, turn_id ORDER BY event_seq
            ) AS notice_position
            FROM fixture_visible
            WHERE (session_id, turn_id) IN (
                SELECT json_extract(value, '$.sessionId'), json_extract(value, '$.turnId')
                FROM json_each(?)
            ) AND sequence IS NULL AND event_seq <= ?
        ) WHERE notice_position <= ? ORDER BY event_seq ASC"
    );
    let rows = store
        .storage
        .query(&sql, &[&requested, &through_event_seq.to_string(), &limit])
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
         FROM fixture_visible n
         WHERE n.session_id = ?1 AND n.event_seq > ?2 AND n.event_seq <= ?3
           AND n.sequence IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM fixture_visible a WHERE a.session_id = n.session_id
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
        | talos_agent_api::SystemNoticeContent::PromptWarning(_) => None,
    };
    if let Some(stage) = stage {
        let query = format!(
            "SELECT {VISIBLE_EVENT_COLUMNS} FROM fixture_visible WHERE session_id = ?1 AND turn_id = ?2 AND placement_stage = ?3"
        );
        if let Some(entry) = transaction
            .query_opt(
                &query,
                &[&notice.identity.session_id, &notice.identity.turn_id, stage],
            )
            .await?
        {
            let entry = parse(&entry)?;
            transaction.commit().await?;
            return Ok(entry);
        }
    }
    let raw = encode_json(&notice.notice, "session notice")?;
    let insert_sql = format!(
        "INSERT INTO fixture_events (session_id, turn_id, sequence, occurred_at, persisted_at, payload_json, history_generation, placement_stage)
         SELECT session_key, ?2, NULL, ?3, ?4, ?5, history_generation, NULLIF(?6, '') FROM sessions WHERE session_key = ?1
         AND (?6 <> '' OR EXISTS (
            SELECT 1 FROM fixture_visible WHERE session_id = ?1 AND turn_id = ?2 AND sequence IS NOT NULL
         ))
         RETURNING {VISIBLE_EVENT_COLUMNS}"
    );
    let rows = transaction
        .query(
            &insert_sql,
            &[
                &notice.identity.session_id,
                &notice.identity.turn_id,
                &occurred_at,
                &persisted_at,
                &raw,
                stage.unwrap_or_default(),
            ],
        )
        .await?;
    let result = rows
        .first()
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                if stage.is_some() {
                    "The placement Session no longer exists."
                } else {
                    "The notice target Turn no longer exists."
                },
            )
        })
        .and_then(parse)?;
    transaction.commit().await?;
    Ok(result)
}

pub(crate) fn parse(row: &Row) -> TalosResult<TimelineEventRecord> {
    if row.get_i64("sequence").is_some() {
        return parse_event_record(row).map(Into::into);
    }
    const MSG: &str = "The stored session notice is incomplete.";
    let raw = row.req_str("payload_json", MSG)?;
    Ok(TimelineEventRecord {
        event_seq: row.req_i64("event_seq", MSG)?,
        persisted_at: row.req_i64("persisted_at", MSG)?,
        event: TimelineEventPayload::SystemNotice(TimelineSystemNotice {
            identity: talos_agent_api::AgentTurnRef::new(
                row.req_str("session_id", MSG)?,
                row.req_str("turn_id", MSG)?,
            ),
            occurred_at: row.req_i64("occurred_at", MSG)?,
            notice: decode_json(&raw, "session notice")?,
        }),
    })
}

use super::{database_error, TalosResult};
use agent_protocol::{SessionTimelineRequest, TimelineImport};
use sqlx::{QueryBuilder, Sqlite, Transaction};

pub(super) async fn positions(
    tx: &mut Transaction<'_, Sqlite>,
    request: &SessionTimelineRequest,
) -> TalosResult<Vec<TimelineImport>> {
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT COALESCE(t.legacy_seq,t.event_seq) AS event_seq, t.persisted_at,
         t.worker_offset, t.notice_json, t.turn_id, e.sequence,
         COALESCE(json_extract(e.settlement_json,'$.type')='finished',0) AS terminal
         FROM timeline t LEFT JOIN agent_events e ON e.event_offset=t.worker_offset
         WHERE t.session_id=",
    );
    query.push_bind(&request.session_id);
    query
        .push(" AND t.generation=")
        .push_bind(request.generation as i64);
    if let Some(after) = request.after {
        query
            .push(" AND COALESCE(t.legacy_seq,t.event_seq)>")
            .push_bind(after);
    }
    if let Some(through) = request.through {
        query
            .push(" AND COALESCE(t.legacy_seq,t.event_seq)<=")
            .push_bind(through);
    }
    if request.terminals_only {
        query.push(" AND json_extract(e.settlement_json,'$.type')='finished'");
    }
    if let Some(turn_id) = &request.turn_id {
        query.push(" AND t.turn_id=").push_bind(turn_id);
    }
    if let Some(sequence) = request.sequence {
        query.push(" AND e.sequence=").push_bind(sequence as i64);
    }
    if !request.turn_ids.is_empty() {
        query.push(" AND t.turn_id IN (");
        let mut ids = query.separated(",");
        for id in &request.turn_ids {
            ids.push_bind(id);
        }
        ids.push_unseparated(")");
    }
    if request.notices_only {
        query.push(" AND t.notice_json IS NOT NULL");
    }
    if request.unadmitted_only {
        query.push(" AND NOT EXISTS (SELECT 1 FROM timeline a WHERE a.session_id=t.session_id AND a.generation=t.generation AND a.turn_id=t.turn_id AND a.worker_offset IS NOT NULL AND COALESCE(a.legacy_seq,a.event_seq)<=").push_bind(request.high_water.unwrap_or(i64::MAX)).push(")");
    }
    if let Some(after) = request.after_worker_offset {
        query.push(" AND t.worker_offset>").push_bind(after);
    }
    if let Some(through) = request.through_worker_offset {
        query.push(" AND t.worker_offset<=").push_bind(through);
    }
    query.push(if request.descending {
        " ORDER BY COALESCE(t.legacy_seq,t.event_seq) DESC"
    } else {
        " ORDER BY COALESCE(t.legacy_seq,t.event_seq) ASC"
    });
    query
        .push(" LIMIT ")
        .push_bind(i64::from(request.limit.unwrap_or(10_000).min(10_000)));
    let rows: Vec<(
        i64,
        i64,
        Option<i64>,
        Option<String>,
        String,
        Option<i64>,
        bool,
    )> = query
        .build_query_as()
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(rows
        .into_iter()
        .map(
            |(event_seq, persisted_at, worker_offset, notice_json, turn_id, sequence, terminal)| {
                TimelineImport {
                    event_seq,
                    persisted_at,
                    worker_offset,
                    notice_json,
                    turn_id,
                    sequence: sequence.and_then(|value| u64::try_from(value).ok()),
                    terminal,
                }
            },
        )
        .collect())
}

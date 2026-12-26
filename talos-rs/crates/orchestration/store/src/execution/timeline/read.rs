use super::{database_error, TalosResult};
use super::{
    expired, PositionFilter, PositionQuery, TimelineEventPayload, TimelineEventRecord,
    TimelinePosition, TimelineSystemNotice,
};
use sqlx::{QueryBuilder, Sqlite, Transaction};

type PositionRow = (
    i64,
    i64,
    Option<i64>,
    Option<String>,
    String,
    Option<i64>,
    bool,
);

pub(super) async fn positions(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    generation: i64,
    request: &PositionQuery,
) -> TalosResult<Vec<TimelinePosition>> {
    let turn_ids = match &request.filter {
        PositionFilter::Notices(ids) => ids.as_slice(),
        _ => &[],
    };
    let notices_only = matches!(
        request.filter,
        PositionFilter::Notices(_) | PositionFilter::UnadmittedNotices { .. }
    );
    if turn_ids.len() > 1_000 {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "A notice batch cannot exceed 1,000 Turns.",
        ));
    }
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT t.event_seq AS event_seq, t.persisted_at,
         t.execution_event_offset, t.notice_json, t.turn_id, e.sequence,
         COALESCE(json_extract(e.settlement_json,'$.type')='finished',0) AS terminal
         FROM timeline t LEFT JOIN execution_events e ON e.event_offset=t.execution_event_offset
         WHERE t.session_id=",
    );
    query.push_bind(id);
    query.push(" AND t.generation=").push_bind(generation);
    if let Some(after) = request.after {
        query.push(" AND t.event_seq>").push_bind(after);
    }
    if let Some(through) = request.through {
        query.push(" AND t.event_seq<=").push_bind(through);
    }
    if matches!(request.filter, PositionFilter::Terminals) {
        query.push(" AND json_extract(e.settlement_json,'$.type')='finished'");
    }
    if let PositionFilter::TurnEvent { turn_id, .. } = &request.filter {
        query.push(" AND t.turn_id=").push_bind(turn_id);
    }
    if let PositionFilter::TurnEvent { sequence, .. } = request.filter {
        query.push(" AND e.sequence=").push_bind(sequence as i64);
    }
    if !turn_ids.is_empty() {
        query.push(" AND t.turn_id IN (");
        let mut ids = query.separated(",");
        for id in turn_ids {
            ids.push_bind(id);
        }
        ids.push_unseparated(")");
    }
    if notices_only {
        query.push(" AND t.notice_json IS NOT NULL");
    }
    if let PositionFilter::UnadmittedNotices { high_water } = request.filter {
        query.push(" AND NOT EXISTS (SELECT 1 FROM timeline a WHERE a.session_id=t.session_id AND a.generation=t.generation AND a.turn_id=t.turn_id AND a.execution_event_offset IS NOT NULL AND a.event_seq<=").push_bind(high_water).push(")");
    }
    if let PositionFilter::ExecutionRange { after, .. } = request.filter {
        query
            .push(" AND t.execution_event_offset>")
            .push_bind(after);
    }
    if let PositionFilter::ExecutionRange { through, .. } = request.filter {
        query
            .push(" AND t.execution_event_offset<=")
            .push_bind(through);
    }
    query.push(if request.descending {
        " ORDER BY t.event_seq DESC"
    } else {
        " ORDER BY t.event_seq ASC"
    });
    let limit = i64::from(request.limit.unwrap_or(10_000).min(10_000));
    query
        .push(" LIMIT ")
        .push_bind(limit + i64::from(notices_only));
    let rows: Vec<PositionRow> = query
        .build_query_as()
        .fetch_all(&mut **tx)
        .await
        .map_err(database_error)?;
    if notices_only {
        let mut counts = std::collections::HashMap::new();
        for row in &rows {
            let count = counts.entry(&row.4).or_insert(0);
            *count += 1;
            if *count > 1024 || rows.len() > limit as usize {
                return Err(talos_error::TalosError::internal(
                    "The notice history exceeds the supported limit.",
                ));
            }
        }
    }
    rows.into_iter()
        .map(
            |(
                event_seq,
                persisted_at,
                execution_event_offset,
                notice_json,
                turn_id,
                sequence,
                terminal,
            )| {
                let identity = talos_agent_api::AgentTurnRef::new(id, &turn_id);
                let notice = notice_json
                    .map(|raw| {
                        let notice: TimelineSystemNotice =
                            serde_json::from_str(&raw).map_err(|_| expired())?;
                        if notice.identity != identity {
                            return Err(expired());
                        }
                        Ok(TimelineEventRecord {
                            event_seq,
                            persisted_at,
                            event: TimelineEventPayload::SystemNotice(notice),
                        })
                    })
                    .transpose()?;
                Ok(TimelinePosition {
                    event_seq,
                    persisted_at,
                    execution_event_offset,
                    notice,
                    identity,
                    sequence: sequence.and_then(|value| u64::try_from(value).ok()),
                    terminal,
                })
            },
        )
        .collect()
}

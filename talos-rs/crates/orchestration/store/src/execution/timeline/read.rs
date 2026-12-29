use super::{database_error, TalosResult};
use super::{
    expired, PositionFilter, PositionQuery, TimelineEventPayload, TimelineEventRecord,
    TimelinePosition, TimelineSystemNotice,
};
use sqlx::{QueryBuilder, Sqlite, Transaction};

/// Shared public visibility allowlist for `timeline t` joined with `sessions s` and
/// `LEFT JOIN execution_events e ON e.event_offset = t.execution_event_offset`.
/// Completed direct-user execution events are verified against their durable admission record;
/// internal agent inputs (`agent_origin`), automation (`automation_origin`), session sends
/// (`session_input`), and events without admission metadata are excluded.
pub(crate) const PRIMARY_VISIBLE_TIMELINE_SQL: &str = "(
    s.kind <> 'primary'
    OR t.notice_json IS NOT NULL
    OR (
        t.execution_event_offset IS NOT NULL
        AND (
            (s.primary_legacy_offset > 0 AND e.event_offset <= s.primary_legacy_offset)
            OR (
                EXISTS(SELECT 1 FROM primary_user_inputs u WHERE u.event_offset=e.event_offset)
            )
        )
    )
)";

/// Shared terminal-event predicate for `timeline t` joined with `sessions s` and
/// `LEFT JOIN execution_events e ON e.event_offset = t.execution_event_offset`.
/// On Primary sessions, only pre-upgrade legacy execution terminals and post-upgrade
/// typed `primaryOutcome` notices are public terminals.
pub(crate) const PRIMARY_TERMINAL_TIMELINE_SQL: &str = "(
    CASE WHEN s.kind = 'primary' THEN
        (
            (t.notice_json IS NOT NULL
             AND json_extract(t.notice_json, '$.notice.content.type') = 'primaryOutcome')
            OR (t.execution_event_offset IS NOT NULL
                AND s.primary_legacy_offset > 0
                AND e.event_offset <= s.primary_legacy_offset
                AND json_extract(e.settlement_json, '$.type') = 'finished')
        )
    ELSE
        COALESCE(json_extract(e.settlement_json, '$.type') = 'finished', 0)
    END
)";

// A handoff can close while the Primary is idle. Project its disposition
// without adding another terminal or changing the keyed notice.
// An admitted return publishes its own outcome through normal settlement.
const HANDOFF_DISPOSITION: &str = "
    CASE WHEN s.kind='primary' AND t.notice_key LIKE 'settled:%'
         AND json_extract(t.notice_json,'$.notice.content.type')='primaryOutcome'
         AND json_extract(t.notice_json,'$.notice.content.data.kind')='handoff' THEN (
        SELECT CASE
            WHEN r.operation_id IS NOT NULL THEN
                CASE WHEN r.state='stopped' AND r.admitted_turn IS NULL THEN 'stopped'
                     WHEN r.state='replaced' THEN 'activity' END
            WHEN MAX(o.state IN ('pending','admitted','detached')) THEN NULL
            WHEN MAX(o.state='stopped') THEN 'stopped'
            WHEN MAX(o.state='replaced') THEN 'activity'
        END
        FROM agent_decisions d JOIN execution_events src ON src.event_offset=d.source_offset
        JOIN agent_operations o ON o.source_offset=d.source_offset AND o.purpose IN ('work','request')
        LEFT JOIN agent_operations r ON r.operation_id='return_'||d.source_offset
        WHERE d.source_offset=CAST(substr(t.notice_key,9) AS INTEGER)
          AND src.session_id=t.session_id AND src.generation=t.generation AND src.turn_id=t.turn_id
          AND d.request_id=json_extract(t.notice_json,'$.notice.content.data.requestId')
    ) END";

type PositionRow = (
    i64,
    i64,
    Option<i64>,
    Option<String>,
    String,
    Option<i64>,
    bool,
    Option<String>,
);

pub(super) async fn positions(
    tx: &mut Transaction<'_, Sqlite>,
    id: &str,
    generation: i64,
    request: &PositionQuery,
) -> TalosResult<Vec<TimelinePosition>> {
    let turn_ids = match &request.filter {
        PositionFilter::Notices(ids) | PositionFilter::TurnVisibleEvents(ids) => ids.as_slice(),
        _ => &[],
    };
    let notices_only = matches!(
        request.filter,
        PositionFilter::Notices(_) | PositionFilter::UnadmittedNotices { .. }
    );
    let execution_events_only = matches!(request.filter, PositionFilter::TurnVisibleEvents(_));
    let internal_raw_read = matches!(
        request.filter,
        PositionFilter::ExecutionRange { .. } | PositionFilter::TurnEvent { .. }
    );
    if turn_ids.len() > 1_000 {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "A notice batch cannot exceed 1,000 Turns.",
        ));
    }
    if execution_events_only && turn_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT t.event_seq AS event_seq, t.persisted_at,
         t.execution_event_offset, t.notice_json, t.turn_id, e.sequence, ",
    );
    query.push(PRIMARY_TERMINAL_TIMELINE_SQL);
    query.push(" AS terminal, ").push(HANDOFF_DISPOSITION);
    query.push(
        " FROM timeline t
         JOIN sessions s ON s.session_key = t.session_id AND s.generation = t.generation
         LEFT JOIN execution_events e ON e.event_offset = t.execution_event_offset
         WHERE t.session_id=",
    );
    query.push_bind(id);
    query.push(" AND t.generation=").push_bind(generation);
    if !internal_raw_read {
        query.push(" AND ");
        query.push(PRIMARY_VISIBLE_TIMELINE_SQL);
    }
    if let Some(after) = request.after {
        query.push(" AND t.event_seq>").push_bind(after);
    }
    if let Some(through) = request.through {
        query.push(" AND t.event_seq<=").push_bind(through);
    }
    if matches!(request.filter, PositionFilter::Terminals) {
        query.push(" AND ");
        query.push(PRIMARY_TERMINAL_TIMELINE_SQL);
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
        // Withdrawal events remain replayable, but the pending set already
        // accounts for them and they must not consume the display notice limit.
        query.push(
            " AND t.notice_json IS NOT NULL AND COALESCE(t.notice_key, '') NOT GLOB 'withdraw:*'",
        );
    }
    if execution_events_only {
        query.push(" AND t.execution_event_offset IS NOT NULL");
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
                disposition,
            )| {
                let identity = talos_agent_api::AgentTurnRef::new(id, &turn_id);
                let notice = notice_json
                    .map(|raw| {
                        let notice: TimelineSystemNotice =
                            serde_json::from_str(&raw).map_err(|_| expired())?;
                        if notice.identity != identity {
                            return Err(expired());
                        }
                        let notice = match (disposition.as_deref(), notice.primary_outcome_notice())
                        {
                            (Some(status), Some(outcome)) => {
                                use talos_agent_api::PrimaryTurnOutcomeKind;
                                let mut projected = outcome.clone();
                                projected.kind = match status {
                                    "stopped" => PrimaryTurnOutcomeKind::Stopped,
                                    "activity" => PrimaryTurnOutcomeKind::Activity,
                                    _ => return Err(expired()),
                                };
                                TimelineSystemNotice::primary_outcome(
                                    identity.clone(),
                                    notice.occurred_at,
                                    projected,
                                )
                            }
                            _ => notice,
                        };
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

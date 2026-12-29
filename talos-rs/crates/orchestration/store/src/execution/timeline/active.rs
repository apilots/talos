use agent_protocol::AgentExecutionCommand;
use talos_agent_api::{ActiveTurnState, AgentTurnRef, TimelineActiveTurn};
use talos_error::{TalosError, TalosResult};
use talos_types::{AutomationInputOrigin, TimelineEventId};

use super::{database_error, decode, read::PRIMARY_VISIBLE_TIMELINE_SQL};

pub(super) async fn active(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    generation: i64,
) -> TalosResult<Option<TimelineActiveTurn>> {
    type ActiveTurnRow = (String, String, i64, i64, bool, bool, Option<String>);
    let row: Option<ActiveTurnRow> = sqlx::query_as(
        "SELECT s.active_turn_id,s.kind,t.event_seq,t.persisted_at,
                COALESCE(json_extract(e.settlement_json,'$.type')='waitingForInput',0),
                COALESCE(c.cancellation_requested,0),
                (SELECT a.request_json FROM turn_admissions a
                 WHERE a.session_id=s.session_key AND a.generation=s.generation
                   AND a.turn_id=s.active_turn_id ORDER BY a.first_offset LIMIT 1)
         FROM sessions s JOIN execution_events e ON e.session_id=s.session_key
           AND e.generation=s.generation AND e.turn_id=s.active_turn_id
         JOIN timeline t ON t.execution_event_offset=e.event_offset
         LEFT JOIN turn_checkpoints c ON c.session_id=s.session_key
           AND c.generation=s.generation AND c.turn_id=s.active_turn_id
         WHERE s.session_key=? AND s.generation=? AND s.binding_json IS NOT NULL AND s.retired=0
         ORDER BY e.event_offset DESC LIMIT 1",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database_error)?;
    let Some((turn, kind, event_seq, persisted_at, waiting, cancellation_requested, command)) = row
    else {
        return Ok(None);
    };
    let raw_command = command
        .as_deref()
        .ok_or_else(|| TalosError::internal("Execution Turn admission is missing."))?;
    let is_primary = kind == "primary";
    let (initial_message_id, automation_input) = if is_primary {
        let value: serde_json::Value = decode(raw_command)?;
        let is_run = value.get("type").and_then(serde_json::Value::as_str) == Some("run");
        let params = value.get("params");
        let has_internal_origin = params.is_some_and(|p| {
            p.get("agent_origin").is_some_and(|v| !v.is_null())
                || p.get("automation_origin").is_some_and(|v| !v.is_null())
                || p.get("session_input").is_some_and(|v| !v.is_null())
        });
        let message_id = if is_run && !has_internal_origin {
            params
                .and_then(|p| p.get("input"))
                .and_then(|i| i.get("messageId"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        } else {
            None
        };
        (message_id, None)
    } else {
        let command: AgentExecutionCommand = decode(raw_command)?;
        match command {
            AgentExecutionCommand::Run { params } => {
                let message_id = params.input.message_id;
                let origin = params
                    .automation_origin
                    .map(|origin| AutomationInputOrigin {
                        message_id: message_id.clone(),
                        origin,
                    });
                (Some(message_id), origin)
            }
            _ => (None, None),
        }
    };
    let public_event_seq = if is_primary {
        let sql = format!(
            "SELECT MAX(t.event_seq)
             FROM timeline t
             JOIN sessions s ON s.session_key = t.session_id AND s.generation = t.generation
             LEFT JOIN execution_events e ON e.event_offset = t.execution_event_offset
             WHERE t.session_id = ? AND t.generation = ? AND {PRIMARY_VISIBLE_TIMELINE_SQL}"
        );
        sqlx::query_scalar::<_, Option<i64>>(&sql)
            .bind(id)
            .bind(generation)
            .fetch_one(&mut **tx)
            .await
            .map_err(database_error)?
            .unwrap_or_default()
    } else {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(event_seq) FROM timeline WHERE session_id=? AND generation=? AND turn_id=? AND notice_key GLOB 'withdraw:*' AND event_seq>?"
        ).bind(id).bind(generation).bind(&turn).bind(event_seq)
        .fetch_one(&mut **tx).await.map_err(database_error)?.unwrap_or(event_seq)
    };
    Ok(Some(TimelineActiveTurn {
        automation_input,
        identity: AgentTurnRef::new(id, &turn),
        initial_message_id,
        state: if waiting {
            ActiveTurnState::WaitingForInput
        } else {
            ActiveTurnState::Running
        },
        cancellation_requested,
        last_event_id: TimelineEventId::from_seq(public_event_seq).to_string(),
        updated_at: persisted_at,
    }))
}

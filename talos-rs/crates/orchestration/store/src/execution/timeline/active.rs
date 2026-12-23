use agent_protocol::AgentExecutionCommand;
use talos_agent_api::{ActiveTurnState, AgentTurnRef, TimelineActiveTurn};
use talos_error::{TalosError, TalosResult};
use talos_types::{AutomationInputOrigin, TimelineEventId};

use super::{database_error, decode, encode};

pub(super) async fn active(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    generation: i64,
) -> TalosResult<Option<String>> {
    let row: Option<(String, i64, i64, bool, bool, Option<String>)> = sqlx::query_as(
        "SELECT s.active_turn_id,t.event_seq,t.persisted_at,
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
    let Some((turn, event_seq, persisted_at, waiting, cancellation_requested, command)) = row
    else {
        return Ok(None);
    };
    let command: AgentExecutionCommand = decode(
        command
            .as_deref()
            .ok_or_else(|| TalosError::internal("Execution Turn admission is missing."))?,
    )?;
    let (initial_message_id, automation_input) = match command {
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
    };
    encode(&TimelineActiveTurn {
        automation_input,
        identity: AgentTurnRef::new(id, &turn),
        initial_message_id,
        state: if waiting {
            ActiveTurnState::WaitingForInput
        } else {
            ActiveTurnState::Running
        },
        cancellation_requested,
        last_event_id: TimelineEventId::from_seq(event_seq).to_string(),
        updated_at: persisted_at,
    })
    .map(Some)
}

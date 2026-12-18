//! Settlement receipts live on the exact journal event, including waits.
use super::*;
use crate::execution::turn::RecordRange;
use talos_types::AutomationMode;

pub(in crate::execution) fn explicit(command: &agent_protocol::AgentExecutionCommand) -> bool {
    let agent_protocol::AgentExecutionCommand::Run { params } = command else {
        return false;
    };
    let input = AgentUserInput {
        content: params
            .input
            .blocks
            .iter()
            .filter_map(|block| match &block.content {
                AgentMessageBlockContent::UserContent(content) => Some(content.clone()),
                _ => None,
            })
            .collect(),
    };
    talos_types::explicit_automation_mode(&input)
        .ok()
        .flatten()
        .is_some()
}

pub(in crate::execution) async fn queue_settlement(
    tx: &mut Transaction<'_, Sqlite>,
    offset: i64,
) -> TalosResult<()> {
    sqlx::query("UPDATE agent_events AS e SET automation_pending=1 WHERE event_offset=?
        AND (EXISTS (SELECT 1 FROM turn_admissions a WHERE a.session_id=e.session_id AND a.generation=e.generation AND a.turn_id=e.turn_id
            AND (a.activated_goal_json IS NOT NULL OR a.explicit_automation=1 OR json_extract(a.request_json,'$.params.automation_origin') IS NOT NULL))
          OR EXISTS (SELECT 1 FROM automation_definitions d WHERE d.session_id=e.session_id AND d.activation_turn_id=e.turn_id))")
        .bind(offset).execute(&mut **tx).await.map_err(database_error)?;
    Ok(())
}

impl WorkerAutomationStore {
    pub async fn pending_settlements(&self, id: Option<&str>) -> TalosResult<Vec<AgentEvent>> {
        let rows:Vec<(String,i64,i64,i64)>=sqlx::query_as("SELECT session_id,generation,body_offset,body_bytes FROM agent_events WHERE automation_pending=1 AND (? IS NULL OR session_id=?) ORDER BY event_offset LIMIT 128")
            .bind(id).bind(id).fetch_all(&self.history.pool).await.map_err(database_error)?;
        let mut events = Vec::with_capacity(rows.len());
        for (session, generation, offset, bytes) in rows {
            let _reader = self.history.session_gate(&session)?.read_owned().await;
            if self.history.current_generation(&session).await? != generation as u64 {
                continue;
            }
            events.push(
                self.history
                    .read_turn_event(&session, generation as u64, RecordRange { offset, bytes })
                    .await?,
            );
        }
        Ok(events)
    }

    pub async fn mark_settled(
        &self,
        event: &AgentEvent,
        notice: Option<AutomationMode>,
    ) -> TalosResult<()> {
        sqlx::query("UPDATE agent_events SET automation_pending=0,automation_notice=? WHERE session_id=? AND turn_id=? AND sequence=? AND automation_pending=1")
            .bind(notice.as_ref().map(encode).transpose()?).bind(&event.identity.session_id).bind(&event.identity.turn_id)
            .bind(event.sequence as i64).execute(&self.history.pool).await.map_err(database_error)?;
        Ok(())
    }

    pub async fn notice(&self, turn: &AgentTurnRef) -> TalosResult<Option<AutomationMode>> {
        let raw:Option<String>=sqlx::query_scalar("SELECT automation_notice FROM agent_events WHERE session_id=? AND turn_id=? AND automation_notice IS NOT NULL ORDER BY sequence DESC LIMIT 1")
            .bind(&turn.session_id).bind(&turn.turn_id).fetch_optional(&self.history.pool).await.map_err(database_error)?;
        raw.as_deref().map(decode).transpose()
    }
}

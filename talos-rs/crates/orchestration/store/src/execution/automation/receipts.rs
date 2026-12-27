//! Settlement receipts live on the exact journal event, including waits.
use super::*;
use crate::execution::turn::RecordRange;
use talos_types::{AutomationMode, AutomationObjectRef};

pub(in crate::execution) fn missing_registration(
    command: agent_protocol::AgentExecutionCommand,
    loop_created: bool,
) -> Option<AutomationMode> {
    let agent_protocol::AgentExecutionCommand::Run { params } = command else {
        return None;
    };
    if params.session_input.is_some()
        || !matches!(params.context.tree_identity, SessionTreeIdentity::Primary)
    {
        return None;
    }
    let input = AgentUserInput {
        content: params
            .input
            .blocks
            .into_iter()
            .filter_map(|block| match block.content {
                AgentMessageBlockContent::UserContent(content) => Some(content),
                _ => None,
            })
            .collect(),
    };
    talos_types::explicit_automation_mode(&input)
        .ok()
        .flatten()
        .filter(|mode| *mode != AutomationMode::Loop || !loop_created)
}

impl SqliteExecutionAutomationStore {
    pub async fn pending_settlements(&self, id: Option<&str>) -> TalosResult<Vec<AgentEvent>> {
        self.pending_settlements_for(id, None).await
    }

    pub async fn pending_settlements_for(
        &self,
        id: Option<&str>,
        target: Option<&AutomationObjectRef>,
    ) -> TalosResult<Vec<AgentEvent>> {
        let (path, object_id) = match target {
            Some(AutomationObjectRef::Goal { goal_id }) => {
                (Some("$.goalId"), Some(goal_id.as_str()))
            }
            Some(AutomationObjectRef::Loop { loop_id }) => {
                (Some("$.loopId"), Some(loop_id.as_str()))
            }
            None => (None, None),
        };
        // Apply the same first-admission provenance as turn_automation_origin before
        // limiting the page. A foreground command never drains unrelated receipts.
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT e.session_id, e.generation, e.body_offset, e.body_bytes
             FROM execution_events e
             JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
             WHERE s.kind <> 'primary' AND e.automation_pending=1 AND (? IS NULL OR e.session_id=?)
               AND (? IS NULL OR (
                   SELECT json_extract(COALESCE(a.activated_goal_json,
                              json_extract(a.request_json, '$.params.automation_origin')), ?)
                   FROM turn_admissions a
                   WHERE a.session_id=e.session_id AND a.generation=e.generation AND a.turn_id=e.turn_id
                   ORDER BY a.first_offset LIMIT 1
               )=?)
             ORDER BY e.event_offset LIMIT 128",
        )
        .bind(id)
        .bind(id)
        .bind(path)
        .bind(path)
        .bind(object_id)
        .fetch_all(&self.history.pool)
        .await
        .map_err(database_error)?;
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

    pub async fn mark_settled(&self, event: &AgentEvent) -> TalosResult<()> {
        sqlx::query("UPDATE execution_events SET automation_pending=0 WHERE session_id=? AND turn_id=? AND sequence=? AND automation_pending=1")
            .bind(&event.identity.session_id).bind(&event.identity.turn_id)
            .bind(event.sequence as i64).execute(&self.history.pool).await.map_err(database_error)?;
        Ok(())
    }
}

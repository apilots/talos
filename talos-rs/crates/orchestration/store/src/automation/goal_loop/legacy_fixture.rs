//! Build pre-cutover rows for projection and migration fixtures.
use super::*;
impl DatabaseAutomationStore {
    pub async fn create_goal(
        &self,
        goal: &SessionGoal,
        turn: Option<&AgentTurnRef>,
    ) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        records::write_goal(tx.as_mut(), goal).await?;
        if let Some(turn) = turn {
            let message=tx.query_opt("SELECT initial_message_id FROM agent_active_turns WHERE session_id=? AND turn_id=?", &[&turn.session_id,&turn.turn_id]).await?.and_then(|r|r.get_string("initial_message_id")).ok_or_else(missing)?;
            admission::bind_input(
                tx.as_mut(),
                turn,
                &AutomationTurnOrigin::Goal {
                    goal_id: goal.id.clone(),
                    objective_revision: goal.objective_revision,
                },
                &message,
            )
            .await?;
        }
        tx.commit().await
    }
    pub async fn create_loop(&self, task: &SessionLoop) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        records::write_loop(tx.as_mut(), task).await?;
        tx.commit().await
    }
    pub async fn goal(&self, id: &str) -> TalosResult<SessionGoal> {
        self.storage
            .query("SELECT * FROM session_goals WHERE id=?", &[id])
            .await?
            .first()
            .map(goal_from_row)
            .transpose()?
            .ok_or_else(missing)
    }
    pub async fn loop_task(&self, id: &str) -> TalosResult<SessionLoop> {
        self.storage
            .query(
                "SELECT * FROM session_loops WHERE id=? AND cleared_at IS NULL",
                &[id],
            )
            .await?
            .first()
            .map(loop_from_row)
            .transpose()?
            .ok_or_else(missing)
    }
    pub async fn origin(&self, turn: &AgentTurnRef) -> TalosResult<Option<AutomationTurnOrigin>> {
        self.storage
            .query_opt(
                "SELECT automation_origin_json FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=1",
                &[&turn.session_id, &turn.turn_id],
            )
            .await?
            .and_then(|r| r.get_string("automation_origin_json"))
            .map(|raw| decode_json(&raw, "automation data"))
            .transpose()
    }
    pub async fn account_usage(
        &self,
        turn: &AgentTurnRef,
        tokens: u64,
        now: i64,
    ) -> TalosResult<()> {
        let tokens = i64::try_from(tokens).map_err(|_| conflict())?;
        let mut tx = self.storage.begin_transaction().await?;
        if let Some(row) = tx.query_opt("SELECT automation_origin_json,automation_accounted_tokens FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=1", &[&turn.session_id, &turn.turn_id]).await? {
            let previous = row.get_i64("automation_accounted_tokens").unwrap_or(0);
            if tokens > previous {
                if let Some(raw) = row.get_string("automation_origin_json") {
                    if let AutomationTurnOrigin::Goal { goal_id, .. } = decode_json(&raw, "automation data")? {
                        tx.execute("UPDATE session_goals SET tokens_used=tokens_used+?,updated_at=CASE WHEN status='complete' THEN updated_at ELSE ? END WHERE id=? AND session_id=?", &[&(tokens-previous).to_string(), &now.to_string(), &goal_id, &turn.session_id]).await?;
                    }
                    tx.execute("UPDATE agent_events SET automation_accounted_tokens=? WHERE event_seq=(SELECT event_seq FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=1 AND automation_accounted_tokens=?)", &[&tokens.to_string(), &turn.session_id, &turn.turn_id, &previous.to_string()]).await?;
                }
            }
        }
        tx.commit().await
    }
}

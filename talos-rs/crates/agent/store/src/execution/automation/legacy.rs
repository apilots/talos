//! Restore pre-cutover definitions exactly once. An interrupted transfer rolls
//! back its receipt together with all definitions and admission metadata.
use super::*;
use agent_protocol::AutomationImport;

impl WorkerAutomationStore {
    pub async fn import_session(
        &self,
        owner: &str,
        context: &AgentContext,
        legacy: &AutomationImport,
        remote: bool,
        peer: &str,
    ) -> TalosResult<()> {
        self.register_session(owner, context, remote, peer).await?;
        let session = &context.session.session_id;
        let mut tx = self.writer(session).await?;
        let accepted=sqlx::query("UPDATE automation_sessions SET imported=1 WHERE session_id=? AND owner=? AND imported=0")
            .bind(session).bind(owner).execute(&mut *tx).await.map_err(database_error)?;
        if accepted.rows_affected() == 0 {
            return Ok(());
        }
        for goal in &legacy.goals {
            if &goal.session_id != session || goal.objective_revision == 0 {
                return Err(conflict());
            }
            if matches!(goal.status, GoalStatus::Paused | GoalStatus::Active) {
                super::definitions::ensure_mode(&mut tx, session, "goal").await?;
            }
            sqlx::query(
                "INSERT INTO automation_definitions(id,session_id,kind,body) VALUES (?,?,'goal',?)",
            )
            .bind(&goal.id)
            .bind(session)
            .bind(encode(goal)?)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        for row in &legacy.loops {
            let task = &row.definition;
            task.schedule.validate()?;
            if &task.session_id != session
                || task.config_revision == 0
                || row.activation_call_id.is_some() != row.activation_turn_id.is_some()
                || row.pending_turn_id.is_some() && row.pending_turn_id != task.latest_turn_id
            {
                return Err(conflict());
            }
            if !row.cleared && task.status == LoopStatus::Active {
                super::definitions::ensure_mode(&mut tx, session, "loop").await?;
            }
            sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body,activation_turn_id,activation_call_id,pending_turn_id,cleared)
                VALUES (?,?,'loop',?,?,?,?,?)").bind(&task.id).bind(session).bind(encode(task)?)
                .bind(&row.activation_turn_id).bind(&row.activation_call_id).bind(&row.pending_turn_id).bind(row.cleared)
                .execute(&mut *tx).await.map_err(database_error)?;
        }
        for row in &legacy.turns {
            let origin = encode(&row.input.origin)?;
            let update=sqlx::query("UPDATE turn_admissions SET activated_goal_json=?,loop_decision_json=?,accounted_tokens=?
                WHERE first_offset=(SELECT a.first_offset FROM turn_admissions a JOIN sessions s USING(session_id,generation)
                    WHERE a.session_id=? AND a.turn_id=? ORDER BY first_offset LIMIT 1)
                AND json_extract(request_json,'$.params.input.messageId')=?
                AND COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin'),?)=?")
                .bind(&origin).bind(row.loop_decision.as_ref().map(encode).transpose()?)
                .bind(i64::try_from(row.accounted_tokens).map_err(|_|conflict())?)
                .bind(session).bind(&row.turn_id).bind(&row.input.message_id).bind(&origin).bind(&origin)
                .execute(&mut *tx).await.map_err(database_error)?;
            if update.rows_affected() != 1 {
                return Err(conflict());
            }
        }
        // Only unresolved Loop settlements are replayable. Already dispatched
        // volatile queue entries are not reconstructed from a missing deadline.
        sqlx::query("UPDATE agent_events SET automation_pending=1 WHERE session_id=?
            AND json_extract(settlement_json,'$.type')='finished'
            AND turn_id IN (SELECT pending_turn_id FROM automation_definitions WHERE session_id=? AND cleared=0 AND status='active')")
            .bind(session).bind(session).execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }
}

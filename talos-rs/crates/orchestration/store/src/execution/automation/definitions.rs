use super::*;

impl SqliteExecutionAutomationStore {
    pub async fn create_goal(
        &self,
        goal: &SessionGoal,
        turn: Option<&AgentTurnRef>,
    ) -> TalosResult<()> {
        let mut tx = self.writer(&goal.session_id).await?;
        ensure_mode(&mut tx, &goal.session_id, "goal").await?;
        sqlx::query(
            "INSERT INTO automation_definitions(id,session_id,kind,body) VALUES (?,?,'goal',?)",
        )
        .bind(&goal.id)
        .bind(&goal.session_id)
        .bind(encode(goal)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if let Some(turn) = turn {
            if turn.session_id != goal.session_id {
                return Err(conflict());
            }
            self.bind(
                &mut tx,
                turn,
                &AutomationTurnOrigin::Goal {
                    goal_id: goal.id.clone(),
                    objective_revision: goal.objective_revision,
                },
            )
            .await?;
        }
        tx.commit().await.map_err(database_error)
    }

    pub async fn create_loop(&self, task: &SessionLoop) -> TalosResult<()> {
        self.insert_loop(task, None).await.map(|_| ())
    }

    pub async fn create_loop_for_call(
        &self,
        task: &SessionLoop,
        turn: &AgentTurnRef,
        call_id: &str,
    ) -> TalosResult<SessionLoop> {
        if call_id.trim().is_empty() || turn.session_id != task.session_id {
            return Err(conflict());
        }
        self.insert_loop(task, Some((turn, call_id))).await
    }

    async fn insert_loop(
        &self,
        task: &SessionLoop,
        call: Option<(&AgentTurnRef, &str)>,
    ) -> TalosResult<SessionLoop> {
        task.schedule.validate()?;
        let mut tx = self.writer(&task.session_id).await?;
        if let Some((turn, call_id)) = call {
            let receipt:Option<String>=sqlx::query_scalar("SELECT body FROM automation_definitions WHERE session_id=? AND activation_turn_id=? AND activation_call_id=?")
                .bind(&turn.session_id).bind(&turn.turn_id).bind(call_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
            if let Some(body) = receipt {
                return decode(&body);
            }
            self.running(&mut tx, turn).await?;
        }
        ensure_mode(&mut tx, &task.session_id, "loop").await?;
        sqlx::query("INSERT INTO automation_definitions(id,session_id,kind,body,activation_turn_id,activation_call_id) VALUES (?,?,'loop',?,?,?)")
            .bind(&task.id).bind(&task.session_id).bind(encode(task)?)
            .bind(call.map(|(turn,_)|&turn.turn_id)).bind(call.map(|(_,id)|id))
            .execute(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(task.clone())
    }

    pub async fn replace_goal(
        &self,
        previous: &SessionGoal,
        next: &SessionGoal,
    ) -> TalosResult<()> {
        if next.id != previous.id || next.session_id != previous.session_id {
            return Err(conflict());
        }
        let mut tx = self.writer(&previous.session_id).await?;
        if matches!(next.status, GoalStatus::Active | GoalStatus::Paused) {
            let active:bool=sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM automation_definitions WHERE session_id=? AND kind='loop' AND status='active' AND cleared=0)")
                .bind(&next.session_id).fetch_one(&mut *tx).await.map_err(database_error)?;
            if active {
                return Err(conflict());
            }
        }
        let update = sqlx::query(
            "UPDATE automation_definitions SET body=?,pending_turn_id=CASE WHEN ? THEN NULL ELSE pending_turn_id END WHERE id=? AND kind='goal' AND body=?",
        )
        .bind(encode(next)?)
        .bind(next.status != GoalStatus::Active || next.objective_revision != previous.objective_revision)
        .bind(&previous.id)
        .bind(encode(previous)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if update.rows_affected() != 1 {
            return Err(conflict());
        }
        // The terminal decision has already committed its branches. If that
        // Turn spent the remaining budget, fence them before acknowledging
        // the source event makes them dispatchable.
        if next.pause_reason == Some(talos_types::GoalPauseReason::BudgetExhausted) {
            sqlx::query(
                "UPDATE agent_operations SET state='stopped' WHERE state='pending'
                 AND source_offset IN (
                     SELECT d.source_offset FROM agent_decisions d
                     JOIN execution_events e ON e.event_offset=d.source_offset
                     JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
                     JOIN agent_session_roots r ON r.session_id=s.session_key
                     JOIN agents a ON a.agent_id=r.agent_id
                     WHERE d.request_id=? AND a.conversation_session_id=? AND e.settled=0
                 )",
            )
            .bind(&previous.latest_turn_id)
            .bind(&previous.session_id)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        }
        tx.commit().await.map_err(database_error)
    }

    pub async fn replace_loop(
        &self,
        previous: &SessionLoop,
        next: &SessionLoop,
    ) -> TalosResult<()> {
        next.schedule.validate()?;
        if next.id != previous.id || next.session_id != previous.session_id {
            return Err(conflict());
        }
        let mut tx = self.writer(&previous.session_id).await?;
        if next.status == LoopStatus::Active {
            ensure_mode(&mut tx, &next.session_id, "loop").await?;
        }
        let update = sqlx::query(
            "UPDATE automation_definitions SET body=?,pending_turn_id=CASE
             WHEN ? OR (? AND EXISTS(SELECT 1 FROM sessions
                 WHERE session_key=automation_definitions.session_id AND kind='primary'))
             THEN NULL ELSE pending_turn_id END
             WHERE id=? AND kind='loop' AND body=? AND cleared=0",
        )
        .bind(encode(next)?)
        .bind(next.next_due_at.is_some() || next.status != LoopStatus::Active)
        .bind(next.config_revision != previous.config_revision)
        .bind(&previous.id)
        .bind(encode(previous)?)
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
        if update.rows_affected() != 1 {
            return Err(conflict());
        }
        tx.commit().await.map_err(database_error)
    }

    pub async fn clear_loop(&self, previous: &SessionLoop) -> TalosResult<()> {
        let mut stopped = previous.clone();
        stopped.status = LoopStatus::Stopped;
        stopped.stop_reason = Some(talos_types::LoopStopReason::UserStopped);
        stopped.next_due_at = None;
        let update=sqlx::query("UPDATE automation_definitions SET body=?,cleared=1,pending_turn_id=NULL WHERE id=? AND kind='loop' AND body=? AND cleared=0")
            .bind(encode(&stopped)?).bind(&previous.id).bind(encode(previous)?)
            .execute(&self.history.pool).await.map_err(database_error)?;
        if update.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }
}

pub(super) async fn ensure_mode(
    tx: &mut Transaction<'_, Sqlite>,
    session: &str,
    kind: &str,
) -> TalosResult<()> {
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM automation_definitions WHERE session_id=? AND cleared=0
        AND (kind='goal' OR ?='goal') AND status IN ('active','paused'))",
    )
    .bind(session)
    .bind(kind)
    .fetch_one(&mut **tx)
    .await
    .map_err(database_error)?;
    if blocked {
        return Err(conflict());
    }
    Ok(())
}

/// Called by SqliteExecutionStore::admit inside the journal transaction.
/// A stale definition cannot acquire a Turn or consume an occurrence.
pub(in crate::execution) async fn admit(
    tx: &mut Transaction<'_, Sqlite>,
    turn: &AgentTurnRef,
    origin: &AutomationTurnOrigin,
) -> TalosResult<()> {
    let changed=match origin {
        AutomationTurnOrigin::Goal{goal_id,objective_revision}=>{
            sqlx::query("UPDATE automation_definitions SET body=json_set(body,'$.latestTurnId',?),
                pending_turn_id=CASE WHEN EXISTS(SELECT 1 FROM sessions WHERE session_key=automation_definitions.session_id AND kind='primary') THEN ? END
                WHERE id=? AND session_id=? AND kind='goal' AND status='active' AND pending_turn_id IS NULL
                AND json_extract(body,'$.objectiveRevision')=?")
                .bind(&turn.turn_id).bind(&turn.turn_id).bind(goal_id).bind(&turn.session_id)
                .bind(i64::try_from(*objective_revision).map_err(|_|conflict())?)
                .execute(&mut **tx).await.map_err(database_error)?
        }
        AutomationTurnOrigin::Loop{loop_id,config_revision,..}=>{
            sqlx::query("UPDATE automation_definitions SET body=json_set(body,'$.latestTurnId',?,'$.nextDueAt',NULL),pending_turn_id=?
                WHERE id=? AND session_id=? AND kind='loop' AND status='active' AND cleared=0 AND pending_turn_id IS NULL
                AND json_extract(body,'$.configRevision')=?")
                .bind(&turn.turn_id).bind(&turn.turn_id).bind(loop_id).bind(&turn.session_id)
                .bind(i64::try_from(*config_revision).map_err(|_|conflict())?)
                .execute(&mut **tx).await.map_err(database_error)?
        }
    };
    if changed.rows_affected() != 1 {
        return Err(conflict());
    }
    Ok(())
}

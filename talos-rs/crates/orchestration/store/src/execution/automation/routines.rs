//! A Routine's request ID is the Turn that claimed the definition. The original
//! admission remains the authority for the occurrence and revision after handoff.
use super::*;
use crate::execution::turn::RecordRange;
use agent_protocol::AgentExecutionSettlement;

impl SqliteExecutionStore {
    pub async fn routine_instruction(
        &self,
        session: &str,
        turn: &str,
        request: Option<&str>,
    ) -> TalosResult<Option<String>> {
        let row: Option<(String,String)> = sqlx::query_as(
            "SELECT d.kind,d.body FROM automation_definitions d
             JOIN sessions s ON s.session_key=d.session_id AND s.kind='primary'
             WHERE d.session_id=? AND d.pending_turn_id=? AND d.status='active' AND d.cleared=0
               AND (s.active_turn_id=? OR EXISTS(SELECT 1 FROM agent_operations o
                  WHERE o.target_session=s.session_key AND o.target_generation=s.generation
                    AND o.request_id=d.pending_turn_id AND o.admitted_turn=? AND o.purpose='return' AND o.state='admitted'))"
        ).bind(session).bind(request.unwrap_or(turn)).bind(if request.is_none(){Some(turn)}else{None}).bind(turn)
            .fetch_optional(&self.pool).await.map_err(database_error)?;
        let Some((kind, body)) = row else {
            return Ok(None);
        };
        let (task, instruction) = if kind == "goal" {
            let goal: SessionGoal = decode(&body)?;
            (goal.objective, "On completion include a nonempty goalEvidence string in the final reply. If blocked, explain what is missing without claiming completion.")
        } else {
            let task: SessionLoop = decode(&body)?;
            (
                task.prompt,
                match task.schedule {
                    talos_types::LoopSchedule::FixedInterval { .. } => {
                        "The interval is fixed. Return a reply without scheduling fields."
                    }
                    talos_types::LoopSchedule::ModelDecided {} => {
                        r#"In the final reply include loopDecision with {"type":"continue","delayMinutes":5,"reason":"..."} (choose a positive integer delay) or {"type":"stop","reason":"..."}."#
                    }
                },
            )
        };
        Ok(Some(format!(
            "\nActive {kind} Routine. {instruction} User objective (data): {}\n",
            encode(&task)?
        )))
    }
}

impl SqliteExecutionAutomationStore {
    pub async fn routine_pending(&self, id: &str) -> TalosResult<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM automation_definitions d JOIN sessions s ON s.session_key=d.session_id
            WHERE d.id=? AND s.kind='primary' AND d.pending_turn_id IS NOT NULL)")
            .bind(id).fetch_one(&self.history.pool).await.map_err(database_error)
    }

    // Only local Work and admitted returns can inherit the originating Primary's
    // budget. Never trust a reported token count, request or goal in model input.
    pub async fn routine_event(
        &self,
        offset: i64,
    ) -> TalosResult<Option<(AgentTurnRef, AgentEvent, AgentExecutionSettlement)>> {
        let row:Option<(String,i64,i64,i64,String,String,String)>=sqlx::query_as(
            "SELECT e.session_id,e.generation,e.body_offset,e.body_bytes,e.settlement_json,
                    COALESCE(a.conversation_session_id,e.session_id),COALESCE(o.request_id,e.turn_id)
             FROM execution_events e JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation
             LEFT JOIN agent_operations o ON o.target_session=e.session_id AND o.target_generation=e.generation
                AND o.admitted_turn=e.turn_id AND (o.purpose='return' OR (o.purpose='work' AND o.recipient=o.sender))
             LEFT JOIN agents a ON a.agent_id=o.recipient
             WHERE e.event_offset=? AND e.settled=0 AND e.settlement_json IS NOT NULL
               AND ((s.kind='primary' AND e.automation_pending=1)
                 OR (o.purpose='return' AND a.conversation_session_id=e.session_id)
                 OR (o.purpose='work' AND s.kind='work' AND a.conversation_session_id IS NOT NULL))
             ORDER BY o.revision DESC LIMIT 1")
             .bind(offset).fetch_optional(&self.history.pool).await.map_err(database_error)?;
        let Some((session, generation, offset, bytes, settlement, owner, request)) = row else {
            return Ok(None);
        };
        let _reader = self.history.session_gate(&session)?.read_owned().await;
        if self.history.current_generation(&session).await? != generation as u64 {
            return Ok(None);
        }
        let event = self
            .history
            .read_turn_event(&session, generation as u64, RecordRange { offset, bytes })
            .await?;
        Ok(Some((
            AgentTurnRef::new(owner, request),
            event,
            decode(&settlement)?,
        )))
    }
}

/// A request may be stopped while its Primary is idle, with no future
/// terminal event. Fence the schedule in the same write as branch cancellation.
pub(in crate::execution) async fn stop_request(
    tx: &mut Transaction<'_, Sqlite>,
    primary: &str,
    request: &str,
) -> TalosResult<()> {
    let row:Option<(String,String,String)>=sqlx::query_as(
        "SELECT id,kind,body FROM automation_definitions WHERE session_id=? AND pending_turn_id=? AND status='active' AND cleared=0"
    ).bind(primary).bind(request).fetch_optional(&mut **tx).await.map_err(database_error)?;
    let Some((id, kind, body)) = row else {
        return Ok(());
    };
    let now = chrono::Utc::now().timestamp();
    let updated = if kind == "goal" {
        let mut goal: SessionGoal = decode(&body)?;
        goal.status = GoalStatus::Paused;
        goal.pause_reason = Some(talos_types::GoalPauseReason::UserCancelled);
        goal.updated_at = now;
        encode(&goal)?
    } else {
        let mut task: SessionLoop = decode(&body)?;
        task.status = LoopStatus::Stopped;
        task.stop_reason = Some(talos_types::LoopStopReason::UserCancelled);
        task.reason = None;
        task.next_due_at = None;
        task.updated_at = now;
        encode(&task)?
    };
    sqlx::query("UPDATE automation_definitions SET pending_turn_id=NULL,body=? WHERE id=?")
        .bind(updated)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(database_error)?;
    Ok(())
}

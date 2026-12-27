use super::*;
use crate::execution::turn::RecordRange;

impl SqliteExecutionAutomationStore {
    pub(super) async fn running(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        turn: &AgentTurnRef,
    ) -> TalosResult<i64> {
        let offset:Option<i64>=sqlx::query_scalar("SELECT a.first_offset FROM sessions s JOIN turn_admissions a ON s.session_key=a.session_id AND a.generation=s.generation AND a.turn_id=s.active_turn_id
            JOIN turn_checkpoints c ON c.session_id=s.session_key AND c.generation=s.generation AND c.turn_id=s.active_turn_id
            WHERE s.session_key=? AND s.active_turn_id=? AND s.binding_json IS NOT NULL AND s.retired=0 AND c.waiting_sequence IS NOT c.last_sequence
            ORDER BY a.first_offset LIMIT 1")
            .bind(&turn.session_id).bind(&turn.turn_id).fetch_optional(&mut **tx).await.map_err(database_error)?;
        if self
            .history
            .cancellations
            .lock()
            .expect("Turn cancellation signals")
            .get(&turn.session_id)
            .is_some_and(|(id, signal)| id == &turn.turn_id && signal.is_requested())
        {
            return Err(conflict());
        }
        offset.ok_or_else(missing)
    }

    pub(super) async fn bind(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        turn: &AgentTurnRef,
        origin: &AutomationTurnOrigin,
    ) -> TalosResult<()> {
        let offset = self.running(tx, turn).await?;
        let body = encode(origin)?;
        let bound=sqlx::query("UPDATE turn_admissions SET activated_goal_json=? WHERE first_offset=?
            AND COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin'),?)=?
            AND EXISTS(SELECT 1 FROM execution_events e WHERE e.session_id=turn_admissions.session_id AND e.generation=turn_admissions.generation
                AND e.turn_id=turn_admissions.turn_id AND e.event_kind='messageCompleted' AND e.message_role='user' AND e.message_id=json_extract(turn_admissions.request_json,'$.params.input.messageId'))")
            .bind(&body).bind(offset).bind(&body).bind(&body).execute(&mut **tx).await.map_err(database_error)?;
        if bound.rows_affected() != 1 {
            return Err(conflict());
        }
        Ok(())
    }

    pub async fn input_origin(
        &self,
        turn: &AgentTurnRef,
    ) -> TalosResult<Option<talos_types::AutomationInputOrigin>> {
        self.history.turn_automation_origin(turn).await
    }
    pub async fn origin(&self, turn: &AgentTurnRef) -> TalosResult<Option<AutomationTurnOrigin>> {
        Ok(self.input_origin(turn).await?.map(|item| item.origin))
    }

    pub async fn record_goal_evidence(
        &self,
        turn: &AgentTurnRef,
        evidence: &str,
    ) -> TalosResult<()> {
        let mut tx = self.writer(&turn.session_id).await?;
        let offset = self.running(&mut tx, turn).await?;
        let changed=sqlx::query("UPDATE turn_admissions SET goal_evidence=? WHERE first_offset=? AND (goal_evidence IS NULL OR goal_evidence=?)")
            .bind(evidence).bind(offset).bind(evidence).execute(&mut *tx).await.map_err(database_error)?;
        if changed.rows_affected() != 1 {
            return Err(conflict());
        }
        tx.commit().await.map_err(database_error)
    }

    pub async fn goal_evidence(&self, turn: &AgentTurnRef) -> TalosResult<Option<String>> {
        sqlx::query_scalar("SELECT goal_evidence FROM turn_admissions a JOIN sessions s ON s.session_key=a.session_id AND s.generation=a.generation
            WHERE a.session_id=? AND a.turn_id=? AND goal_evidence IS NOT NULL ORDER BY first_offset LIMIT 1")
            .bind(&turn.session_id).bind(&turn.turn_id).fetch_optional(&self.history.pool).await.map_err(database_error)
    }

    pub async fn record_loop_decision(
        &self,
        turn: &AgentTurnRef,
        decision: &LoopWakeDecision,
    ) -> TalosResult<()> {
        let mut tx = self.writer(&turn.session_id).await?;
        let offset = self.running(&mut tx, turn).await?;
        sqlx::query("UPDATE turn_admissions SET loop_decision_json=? WHERE first_offset=?")
            .bind(encode(decision)?)
            .bind(offset)
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
        tx.commit().await.map_err(database_error)
    }
    pub async fn loop_decision(
        &self,
        turn: &AgentTurnRef,
    ) -> TalosResult<Option<LoopWakeDecision>> {
        let body:Option<String>=sqlx::query_scalar("SELECT loop_decision_json FROM turn_admissions a JOIN sessions s ON s.session_key=a.session_id AND s.generation=a.generation
            WHERE a.session_id=? AND a.turn_id=? AND loop_decision_json IS NOT NULL ORDER BY first_offset LIMIT 1")
            .bind(&turn.session_id).bind(&turn.turn_id).fetch_optional(&self.history.pool).await.map_err(database_error)?;
        body.as_deref().map(decode).transpose()
    }

    pub async fn pending_loop_terminal(&self, id: &str) -> TalosResult<Option<AgentEvent>> {
        let row:Option<(String,String)>=sqlx::query_as("SELECT session_id,pending_turn_id FROM automation_definitions WHERE id=? AND kind='loop' AND cleared=0 AND pending_turn_id IS NOT NULL")
            .bind(id).fetch_optional(&self.history.pool).await.map_err(database_error)?;
        let Some((session, turn)) = row else {
            return Ok(None);
        };
        self.fact(
            &AgentTurnRef::new(session, turn),
            "json_extract(settlement_json,'$.type')='finished'",
            "DESC",
        )
        .await
    }

    // Only private constant predicates are used here. Read the indexed record
    // even when the full Turn would exceed the bounded replay page.
    async fn fact(
        &self,
        turn: &AgentTurnRef,
        predicate: &str,
        order: &str,
    ) -> TalosResult<Option<AgentEvent>> {
        let _reader = self
            .history
            .session_gate(&turn.session_id)?
            .read_owned()
            .await;
        let generation = self.history.current_generation(&turn.session_id).await?;
        let sql=format!("SELECT body_offset,body_bytes FROM execution_events WHERE session_id=? AND turn_id=? AND generation=? AND {predicate} ORDER BY sequence {order} LIMIT 1");
        let row: Option<(i64, i64)> = sqlx::query_as(&sql)
            .bind(&turn.session_id)
            .bind(&turn.turn_id)
            .bind(generation as i64)
            .fetch_optional(&self.history.pool)
            .await
            .map_err(database_error)?;
        let Some((offset, bytes)) = row else {
            return Ok(None);
        };
        self.history
            .read_turn_event(&turn.session_id, generation, RecordRange { offset, bytes })
            .await
            .map(Some)
    }

    /// Scan only indexed tool blocks and completed Agent messages, one
    /// journal record at a time, independently of replay page limits.
    pub async fn any_tool_block(
        &self,
        terminal: &AgentEvent,
        matches: impl Fn(&talos_agent_api::AgentMessageBlock) -> bool,
    ) -> TalosResult<bool> {
        let turn = &terminal.identity;
        let _reader = self
            .history
            .session_gate(&turn.session_id)?
            .read_owned()
            .await;
        let generation = self.history.current_generation(&turn.session_id).await?;
        let mut after = -1i64;
        loop {
            let rows:Vec<(i64,i64,i64)>=sqlx::query_as("SELECT sequence,body_offset,body_bytes FROM execution_events WHERE session_id=? AND turn_id=? AND generation=? AND sequence>? AND sequence<=? AND (event_kind='messageBlockCompleted' OR (event_kind='messageCompleted' AND message_role='agent')) ORDER BY sequence LIMIT 64")
                .bind(&turn.session_id).bind(&turn.turn_id).bind(generation as i64).bind(after).bind(terminal.sequence as i64).fetch_all(&self.history.pool).await.map_err(database_error)?;
            let done = rows.len() < 64;
            for (seq, offset, bytes) in rows {
                after = seq;
                let event = self
                    .history
                    .read_turn_event(&turn.session_id, generation, RecordRange { offset, bytes })
                    .await?;
                match event.payload {
                    AgentEventPayload::MessageBlockCompleted(data) if matches(&data.block) => {
                        return Ok(true)
                    }
                    AgentEventPayload::MessageCompleted(data)
                        if data.blocks.iter().any(&matches) =>
                    {
                        return Ok(true)
                    }
                    _ => {}
                }
            }
            if done {
                return Ok(false);
            }
        }
    }

    pub async fn initial_user_input(
        &self,
        turn: &AgentTurnRef,
    ) -> TalosResult<Option<AgentUserInput>> {
        match self
            .fact(
                turn,
                "event_kind='messageCompleted' AND message_role='user'
                    AND message_id=(SELECT json_extract(a.request_json,'$.params.input.messageId')
                    FROM turn_admissions a WHERE a.session_id=execution_events.session_id
                    AND a.generation=execution_events.generation AND a.turn_id=execution_events.turn_id
                    ORDER BY a.first_offset LIMIT 1)",
                "ASC",
            )
            .await?
            .map(|e| e.payload)
        {
            Some(AgentEventPayload::MessageCompleted(message)) => Ok(Some(AgentUserInput {
                content: message
                    .blocks
                    .into_iter()
                    .filter_map(|b| match b.content {
                        AgentMessageBlockContent::UserContent(content) => Some(content),
                        _ => None,
                    })
                    .collect(),
            })),
            _ => Ok(None),
        }
    }
    pub async fn observed_metrics(
        &self,
        turn: &AgentTurnRef,
    ) -> TalosResult<Option<talos_agent_api::AgentRunMetrics>> {
        match self
            .fact(turn, "event_kind='metricsUpdated'", "DESC")
            .await?
            .map(|e| e.payload)
        {
            Some(AgentEventPayload::MetricsUpdated(metrics)) => Ok(Some(metrics)),
            _ => Ok(None),
        }
    }
    pub async fn has_user_steer(&self, turn: &AgentTurnRef) -> TalosResult<bool> {
        let Some(trigger) = self.input_origin(turn).await? else {
            return Ok(false);
        };
        let _reader = self
            .history
            .session_gate(&turn.session_id)?
            .read_owned()
            .await;
        let generation = self.history.current_generation(&turn.session_id).await?;
        let rows:Vec<(i64,i64)>=sqlx::query_as("SELECT body_offset,body_bytes FROM execution_events WHERE session_id=? AND turn_id=? AND generation=? AND event_kind='messageCompleted' AND message_role='user' AND message_id<>?")
            .bind(&turn.session_id).bind(&turn.turn_id).bind(generation as i64).bind(trigger.message_id)
            .fetch_all(&self.history.pool).await.map_err(database_error)?;
        for (offset, bytes) in rows {
            let event = self
                .history
                .read_turn_event(&turn.session_id, generation, RecordRange { offset, bytes })
                .await?;
            if let AgentEventPayload::MessageCompleted(message) = event.payload {
                if message.blocks.iter().any(|block| {
                    matches!(
                        &block.content,
                        AgentMessageBlockContent::UserContent(
                            AgentUserContent::Text { .. } | AgentUserContent::File { .. }
                        )
                    )
                }) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub async fn account_usage(
        &self,
        turn: &AgentTurnRef,
        tokens: u64,
        now: i64,
    ) -> TalosResult<()> {
        self.account_linked_usage(turn, turn, tokens, now).await
    }

    pub async fn account_linked_usage(
        &self,
        turn: &AgentTurnRef,
        source: &AgentTurnRef,
        tokens: u64,
        now: i64,
    ) -> TalosResult<()> {
        let tokens = i64::try_from(tokens).map_err(|_| conflict())?;
        let mut tx = self.writer(&source.session_id).await?;
        let row:Option<(i64,i64,Option<String>)>=sqlx::query_as(
            "SELECT t.first_offset,t.accounted_tokens,COALESCE(r.activated_goal_json,json_extract(r.request_json,'$.params.automation_origin'))
             FROM turn_admissions t JOIN sessions s ON s.session_key=t.session_id AND s.generation=t.generation
             JOIN turn_admissions r ON r.session_id=? AND r.turn_id=?
             JOIN sessions owner ON owner.session_key=r.session_id AND owner.generation=r.generation
             WHERE t.session_id=? AND t.turn_id=? AND ((t.session_id=r.session_id AND t.turn_id=r.turn_id)
               OR EXISTS(SELECT 1 FROM agent_operations o JOIN agents a ON a.agent_id=o.recipient
                  WHERE o.target_session=t.session_id AND o.target_generation=t.generation AND o.admitted_turn=t.turn_id
                  AND (o.purpose='return' OR (o.purpose='work' AND o.sender=o.recipient)) AND o.request_id=r.turn_id
                  AND a.conversation_session_id=r.session_id))
             ORDER BY t.first_offset,r.first_offset LIMIT 1")
            .bind(&source.session_id).bind(&source.turn_id).bind(&turn.session_id).bind(&turn.turn_id)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        if let Some((offset, previous, Some(body))) = row {
            if tokens > previous {
                if let AutomationTurnOrigin::Goal { goal_id, .. } = decode(&body)? {
                    let raw:String=sqlx::query_scalar("SELECT body FROM automation_definitions WHERE id=? AND session_id=? AND kind='goal'")
                        .bind(&goal_id).bind(&source.session_id).fetch_one(&mut *tx).await.map_err(database_error)?;
                    let mut goal: SessionGoal = decode(&raw)?;
                    goal.tokens_used = goal
                        .tokens_used
                        .checked_add((tokens - previous) as u64)
                        .ok_or_else(conflict)?;
                    if goal.status != GoalStatus::Complete {
                        goal.updated_at = now;
                    }
                    sqlx::query("UPDATE automation_definitions SET body=? WHERE id=?")
                        .bind(encode(&goal)?)
                        .bind(goal_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(database_error)?;
                }
                sqlx::query("UPDATE turn_admissions SET accounted_tokens=? WHERE first_offset=?")
                    .bind(tokens)
                    .bind(offset)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
            }
        }
        tx.commit().await.map_err(database_error)
    }
}

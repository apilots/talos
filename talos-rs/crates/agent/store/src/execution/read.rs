use agent_protocol::{
    AgentCommittedEvent, AgentExecutionSettlement, AgentSessionContext, AgentSessionEventsParams,
    AgentSessionEventsResult, MAX_EXECUTION_PAGE_BYTES, MAX_EXECUTION_PAGE_EVENTS,
};
use talos_agent_api::{trajectory::SessionHistorySupplement, AgentEvent, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::turn::RecordRange;
use super::{cursor, database_error, decode, encode, WorkerExecutionStore};

type StoredExecutionEvent = (
    i64,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

impl WorkerExecutionStore {
    /// Includes waiting Turns: removing their definition would strand a live interaction.
    pub async fn has_unfinished_agent_turns(&self, agent_id: &str) -> TalosResult<bool> {
        let exists: i64 = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions WHERE active_turn_id IS NOT NULL AND json_extract(binding_json, '$.agent_id') = ?)")
            .bind(agent_id).fetch_one(&self.pool).await.map_err(database_error)?;
        Ok(exists != 0)
    }

    pub async fn execution_state(
        &self,
        session: &AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        let _reader = self.session_gate(&session.session_id)?.read_owned().await;
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE session_id = ?")
            .bind(&session.session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(database_error)?;
        if exists == 0 {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = Self::binding(&mut tx, session).await?;
        let terminal: Option<(String, i64)> = sqlx::query_as("SELECT turn_id, sequence FROM agent_events WHERE session_id = ? AND generation = ? AND json_extract(settlement_json, '$.type') = 'finished' ORDER BY event_offset DESC LIMIT 1").bind(&session.session_id).bind(generation as i64).fetch_optional(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(Some(agent_protocol::SessionExecutionState {
            history_cursor: talos_types::SessionHistoryCursor {
                history_generation: generation,
                completed_event_sequence: terminal
                    .as_ref()
                    .map_or(0, |(_, sequence)| *sequence as u64),
                completed_turn_id: terminal.map(|(turn, _)| turn),
            },
            active_turn: active
                .as_ref()
                .map(|turn| AgentTurnRef::new(&session.session_id, turn)),
            coordinator_id: None,
            handoff_ready: active.is_none(),
        }))
    }

    pub async fn read_events(
        &self,
        params: AgentSessionEventsParams,
    ) -> TalosResult<AgentSessionEventsResult> {
        let _reader = self
            .session_gate(&params.session.session_id)?
            .read_owned()
            .await;
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE session_id=?")
            .bind(&params.session.session_id)
            .fetch_one(&self.pool)
            .await
            .map_err(database_error)?;
        if exists == 0 {
            if params.after_cursor.as_ref().is_some_and(|cursor| {
                cursor.session_id != params.session.session_id
                    || cursor.offset != 0
                    || cursor.generation != 0
            }) {
                return Err(invalid_cursor());
            }
            return Ok(AgentSessionEventsResult {
                events: Vec::new(),
                next_cursor: cursor(&params.session, 0, 0),
                has_more: false,
                active_turn: None,
            });
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = Self::binding(&mut tx, &params.session).await?;
        let after = match params.after_cursor {
            Some(after) => {
                if after.session_id != params.session.session_id || after.offset < 0 {
                    return Err(invalid_cursor());
                }
                if after.generation != generation {
                    return Err(TalosError::new(
                        ErrorCode::EventCursorExpired,
                        "Worker execution cursor belongs to a cleared Session generation.",
                    ));
                }
                if after.offset > 0 {
                    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent_events WHERE session_id = ? AND generation = ? AND event_offset = ?")
                        .bind(&params.session.session_id).bind(generation as i64).bind(after.offset)
                        .fetch_one(&mut *tx).await.map_err(database_error)?;
                    if exists != 1 {
                        return Err(invalid_cursor());
                    }
                }
                after.offset
            }
            None => 0,
        };
        let limit = params.limit.clamp(1, MAX_EXECUTION_PAGE_EVENTS);
        let rows: Vec<StoredExecutionEvent> = sqlx::query_as("SELECT e.event_offset, e.body_offset, e.body_bytes, e.settlement_json, a.request_json, (SELECT first_admission.request_json FROM turn_admissions first_admission WHERE first_admission.session_id=e.session_id AND first_admission.generation=e.generation AND first_admission.turn_id=e.turn_id ORDER BY first_admission.first_offset LIMIT 1), e.capture_json FROM agent_events e LEFT JOIN turn_admissions a ON a.session_id=e.session_id AND a.generation=e.generation AND e.event_offset BETWEEN a.first_offset AND a.last_offset WHERE e.session_id = ? AND e.generation = ? AND e.event_offset > ? ORDER BY e.event_offset LIMIT ?")
            .bind(&params.session.session_id).bind(generation as i64).bind(after).bind((limit + 1) as i64)
            .fetch_all(&mut *tx).await.map_err(database_error)?;
        let mut events = Vec::new();
        let mut bytes = 1024;
        let mut next = after;
        let mut body_budget = 0;
        let ranges: Vec<_> = rows
            .iter()
            .take(limit)
            .map(|(_, offset, bytes, ..)| RecordRange {
                offset: *offset,
                bytes: *bytes,
            })
            .take_while(|range| {
                body_budget += range.bytes;
                body_budget <= MAX_EXECUTION_PAGE_BYTES as i64
            })
            .collect();
        let mut has_more = rows.len() > ranges.len();
        tx.commit().await.map_err(database_error)?;
        let bodies = self
            .read_turn_events(&params.session.session_id, generation, ranges)
            .await?;
        for ((offset, _, _, settlement, admission, first_admission, capture), event) in
            rows.into_iter().zip(bodies)
        {
            let admitted_command = admission
                .as_deref()
                .map(decode::<agent_protocol::AgentExecutionCommand>)
                .transpose()?;
            let first_command = if admitted_command.is_none() {
                first_admission
                    .as_deref()
                    .map(decode::<agent_protocol::AgentExecutionCommand>)
                    .transpose()?
            } else {
                None
            };
            let execution_purpose = admitted_command
                .as_ref()
                .or(first_command.as_ref())
                .map(super::command_purpose)
                .ok_or_else(|| TalosError::internal("Worker event admission is missing."))?;
            let (command, automation_input, delivery_input, execution_model) = admitted_command
                .as_ref()
                .map(|command| super::command_metadata(command, &event))
                .unwrap_or_default();
            let record = AgentCommittedEvent {
                execution_purpose,
                history_supplement: capture.as_deref().map(decode).transpose()?,
                execution_model,
                cursor: cursor(&params.session, generation, offset),
                event,
                settlement: settlement.as_deref().map(decode).transpose()?,
                command,
                automation_input,
                delivery_input,
            };
            let size = encode(&record)?.len();
            if bytes + size > MAX_EXECUTION_PAGE_BYTES {
                has_more = true;
                break;
            }
            bytes += size;
            next = offset;
            events.push(record);
        }
        Ok(AgentSessionEventsResult {
            events,
            next_cursor: cursor(&params.session, generation, next),
            has_more,
            active_turn: active.map(|turn| AgentTurnRef::new(&params.session.session_id, turn)),
        })
    }

    /// Read an original admission only when its complete request matches.
    pub async fn admission(
        &self,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        request: &agent_protocol::AgentExecutionCommand,
    ) -> TalosResult<Option<Vec<AgentEvent>>> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let input_id = super::command_key(request)?;
        let row: Option<(String, i64, i64)> = sqlx::query_as("SELECT request_json, first_offset, last_offset FROM turn_admissions WHERE session_id = ? AND generation = COALESCE((SELECT generation FROM sessions WHERE session_id = ?), 0) AND input_id = ?")
            .bind(&identity.session_id).bind(&identity.session_id).bind(input_id)
            .fetch_optional(&self.pool).await.map_err(database_error)?;
        let Some((original, first, last)) = row else {
            return Ok(None);
        };
        if decode::<agent_protocol::AgentExecutionCommand>(&original)? != *request {
            return Err(TalosError::new(ErrorCode::IdempotencyConflict, "Worker command identity was already admitted with different input or configuration."));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, _) = Self::binding(&mut tx, session).await?;
        let ranges: Vec<(i64, i64)> = sqlx::query_as("SELECT body_offset, body_bytes FROM agent_events WHERE session_id = ? AND generation = ? AND event_offset BETWEEN ? AND ? ORDER BY event_offset")
            .bind(&identity.session_id).bind(generation as i64).bind(first).bind(last).fetch_all(&mut *tx).await.map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        self.read_turn_events(
            &identity.session_id,
            generation,
            ranges
                .into_iter()
                .map(|(offset, bytes)| RecordRange { offset, bytes })
                .collect(),
        )
        .await
        .map(Some)
    }

    pub async fn is_retired(&self, session_id: &str) -> TalosResult<bool> {
        let value: Option<i64> =
            sqlx::query_scalar("SELECT retired FROM sessions WHERE session_id=?")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?;
        Ok(value == Some(1))
    }

    /// Retrieve an admitted scope for an exact authorized interrupt or local recovery.
    pub async fn session_scope(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<AgentSessionContext>> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT binding_json FROM sessions WHERE session_id=?")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?;
        value.as_deref().map(decode).transpose()
    }

    pub async fn turn_automation_origin(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<talos_types::AutomationInputOrigin>> {
        type AutomationOriginRow = (Option<String>, Option<String>, Option<String>, i64);
        let row: Option<AutomationOriginRow> = sqlx::query_as("SELECT CASE WHEN length(CAST(COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) AS BLOB))<=? THEN COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) END, CASE WHEN length(CAST(json_extract(request_json,'$.params.input.messageId') AS BLOB))<=? THEN json_extract(request_json,'$.params.input.messageId') END, CASE WHEN length(CAST(json_extract(request_json,'$.params.delivery_input') AS BLOB))<=? THEN json_extract(request_json,'$.params.delivery_input') END, COALESCE(length(CAST(COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) AS BLOB)),0)+COALESCE(length(CAST(json_extract(request_json,'$.params.input.messageId') AS BLOB)),0)+COALESCE(length(CAST(json_extract(request_json,'$.params.delivery_input') AS BLOB)),0) FROM turn_admissions WHERE session_id=? AND turn_id=? AND generation=(SELECT generation FROM sessions WHERE session_id=?) ORDER BY first_offset LIMIT 1")
            .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64).bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64).bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64).bind(&identity.session_id).bind(&identity.turn_id).bind(&identity.session_id).fetch_optional(&self.pool).await.map_err(database_error)?;
        match row {
            Some((_, _, _, bytes))
                if bytes as usize > agent_protocol::MAX_EXECUTION_EVENT_BYTES =>
            {
                Err(TalosError::new(
                    ErrorCode::ContextWindowExceeded,
                    "Worker history automation metadata exceeds its bounded read limit.",
                ))
            }
            Some((Some(_), _, Some(_), _)) => Err(TalosError::internal(
                "Worker Turn carries conflicting automation and delivery origins.",
            )),
            Some((Some(origin), Some(message_id), None, _)) => {
                Ok(Some(talos_types::AutomationInputOrigin {
                    message_id,
                    origin: decode(&origin)?,
                }))
            }
            Some((Some(_), None, None, _)) => Err(TalosError::internal(
                "Worker history automation message identity is missing.",
            )),
            _ => Ok(None),
        }
    }

    pub async fn turn_delivery_input(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<String>> {
        type DeliveryInputRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
        );
        let row: Option<DeliveryInputRow> = sqlx::query_as(
            "SELECT CASE WHEN json_type(request_json,'$.params.delivery_input')='text' AND length(CAST(json_extract(request_json,'$.params.delivery_input') AS BLOB))<=? THEN json_extract(request_json,'$.params.delivery_input') END,
                    CASE WHEN length(CAST(COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) AS BLOB))<=? THEN COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) END,
                    CASE WHEN length(CAST(json_extract(request_json,'$.params.input.messageId') AS BLOB))<=? THEN json_extract(request_json,'$.params.input.messageId') END,
                    json_type(request_json,'$.params.delivery_input'),
                    COALESCE(length(CAST(json_extract(request_json,'$.params.delivery_input') AS BLOB)),0)+COALESCE(length(CAST(COALESCE(activated_goal_json,json_extract(request_json,'$.params.automation_origin')) AS BLOB)),0)+COALESCE(length(CAST(json_extract(request_json,'$.params.input.messageId') AS BLOB)),0)
             FROM turn_admissions
             WHERE session_id=? AND turn_id=? AND generation=(SELECT generation FROM sessions WHERE session_id=?)
             ORDER BY first_offset LIMIT 1",
        )
        .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
        .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
        .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
        .bind(&identity.session_id)
        .bind(&identity.turn_id)
        .bind(&identity.session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        match row {
            Some((_, _, _, _, bytes))
                if bytes as usize > agent_protocol::MAX_EXECUTION_EVENT_BYTES =>
            {
                Err(TalosError::new(
                    ErrorCode::ContextWindowExceeded,
                    "Worker history delivery metadata exceeds its bounded read limit.",
                ))
            }
            Some((_, _, _, Some(kind), _)) if kind != "null" && kind != "text" => Err(
                TalosError::internal("Worker history delivery metadata has an invalid type."),
            ),
            Some((Some(_), Some(_), _, _, _)) => Err(TalosError::internal(
                "Worker Turn carries conflicting automation and delivery origins.",
            )),
            Some((Some(delivery_id), None, Some(message_id), _, _)) => {
                if delivery_id.trim().is_empty() || delivery_id != message_id {
                    return Err(TalosError::internal(
                        "Worker history delivery identity does not match its admitted input.",
                    ));
                }
                Ok(Some(delivery_id))
            }
            Some((Some(_), None, None, _, _)) => Err(TalosError::internal(
                "Worker history delivery message identity is missing.",
            )),
            _ => Ok(None),
        }
    }

    pub async fn read_payload(
        &self,
        params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        if params.identity.session_id != params.session.session_id || params.payload_id.is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Worker payload identity does not match Session.",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, _) = Self::binding(&mut tx, &params.session).await?;
        let body:Option<String>=sqlx::query_scalar("SELECT payload.value FROM session_history_supplements s,json_each(s.supplement_json,'$.payloads') payload WHERE s.session_id=? AND s.generation=? AND s.turn_id=? AND payload.key=? AND EXISTS (SELECT 1 FROM agent_events e WHERE e.session_id=s.session_id AND e.generation=s.generation AND e.turn_id=s.turn_id AND json_extract(e.settlement_json,'$.type')='finished')").bind(&params.session.session_id).bind(generation as i64).bind(&params.identity.turn_id).bind(&params.payload_id).fetch_optional(&mut *tx).await.map_err(database_error)?;
        let body = body.ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                "Worker execution payload is unavailable.",
            )
        })?;
        let _: talos_agent_api::trajectory::TrajectoryPayload = decode(&body)?;
        let start = usize::try_from(params.offset).map_err(|_| invalid_cursor())?;
        if start > body.len() || !body.is_char_boundary(start) {
            return Err(invalid_cursor());
        }
        let mut end = start
            .saturating_add(params.limit.clamp(4, 256 * 1024))
            .min(body.len());
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        let result = agent_protocol::AgentExecutionPayloadResult {
            data: body[start..end].to_owned(),
            next_offset: (end < body.len()).then_some(end as u64),
        };
        tx.commit().await.map_err(database_error)?;
        Ok(result)
    }

    /// Resolve a Provider reference only for the current locally committed waiting baseline.
    pub async fn waiting_continuation(
        &self,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        waiting_sequence: u64,
    ) -> TalosResult<talos_agent_api::AgentContinuationRef> {
        if session.session_id != identity.session_id {
            return Err(super::conflict());
        }
        let _reader = self.session_gate(&session.session_id)?.read_owned().await;
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) = Self::binding(&mut tx, session).await?;
        if active.as_deref() != Some(identity.turn_id.as_str()) {
            return Err(super::conflict());
        }
        let value: Option<(String, i64, i64, i64, String)> = sqlx::query_as("SELECT c.provider_continuation_json,c.last_sequence,e.body_offset,e.body_bytes,e.settlement_json FROM turn_checkpoints c JOIN agent_events e ON e.session_id=c.session_id AND e.generation=c.generation AND e.turn_id=c.turn_id AND e.sequence=c.waiting_sequence WHERE c.session_id=? AND c.generation=? AND c.turn_id=? AND c.waiting_sequence=? AND c.provider_continuation_json IS NOT NULL AND e.settlement_json IS NOT NULL")
            .bind(&session.session_id).bind(generation as i64).bind(&identity.turn_id).bind(i64::try_from(waiting_sequence).map_err(|_| super::conflict())?)
            .fetch_optional(&mut *tx).await.map_err(database_error)?;
        let (reference, last_sequence, offset, bytes, settlement) = value.ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                "Worker private continuation does not match its committed waiting state.",
            )
        })?;
        tx.commit().await.map_err(database_error)?;
        let event = self
            .read_turn_event(
                &session.session_id,
                generation,
                RecordRange { offset, bytes },
            )
            .await?;
        let settlement: AgentExecutionSettlement = decode(&settlement)?;
        let reference: talos_agent_api::AgentContinuationRef = decode(&reference)?;
        if last_sequence as u64 != waiting_sequence
            || !matches!(
                event.payload,
                talos_agent_api::AgentEventPayload::WaitingForInput(_)
            )
            || !matches!(settlement, AgentExecutionSettlement::WaitingForInput { .. })
            || reference.opaque_id.trim().is_empty()
        {
            return Err(super::conflict());
        }
        Ok(reference)
    }

    /// An accepted steer is also a completed User message, but cannot identify
    /// the Turn for retry. Read just the matching terminal body from this generation.
    pub async fn terminal_by_initial_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> TalosResult<Option<AgentEvent>> {
        let _reader = self.session_gate(session_id)?.read_owned().await;
        let generation = self.current_generation(session_id).await?;
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT terminal.body_offset, terminal.body_bytes
             FROM agent_events AS input
             JOIN agent_events AS terminal USING (session_id,generation,turn_id)
             WHERE input.session_id=? AND input.generation=? AND input.message_id=?
               AND input.event_kind='messageCompleted' AND input.message_role='user'
               AND NOT EXISTS (
                 SELECT 1 FROM agent_events AS earlier
                 WHERE earlier.session_id=input.session_id AND earlier.generation=input.generation
                   AND earlier.turn_id=input.turn_id AND earlier.sequence<input.sequence
                   AND earlier.event_kind='messageCompleted' AND earlier.message_role='user')
               AND json_extract(terminal.settlement_json,'$.type')='finished'
             LIMIT 2",
        )
        .bind(session_id)
        .bind(generation as i64)
        .bind(message_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        match rows.as_slice() {
            [] => Ok(None),
            &[(offset, bytes)] => self
                .read_turn_event(session_id, generation, RecordRange { offset, bytes })
                .await
                .map(Some),
            _ => Err(TalosError::internal(
                "initial Agent message resolves to multiple terminal Turns",
            )),
        }
    }

    pub async fn settlement(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<(AgentEvent, AgentExecutionSettlement)>> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let generation = self.current_generation(&identity.session_id).await?;
        let value: Option<(i64, i64, String)> = sqlx::query_as("SELECT body_offset, body_bytes, settlement_json FROM agent_events WHERE session_id = ? AND turn_id = ? AND generation = ? AND settlement_json IS NOT NULL ORDER BY event_offset DESC LIMIT 1")
            .bind(&identity.session_id).bind(&identity.turn_id).bind(generation as i64).fetch_optional(&self.pool).await.map_err(database_error)?;
        let Some((offset, bytes, settlement)) = value else {
            return Ok(None);
        };
        let event = self
            .read_turn_event(
                &identity.session_id,
                generation,
                RecordRange { offset, bytes },
            )
            .await?;
        Ok(Some((event, decode(&settlement)?)))
    }

    pub async fn turn_events(&self, identity: &AgentTurnRef) -> TalosResult<Vec<AgentEvent>> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let generation = self.current_generation(&identity.session_id).await?;
        let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT body_offset, body_bytes FROM agent_events WHERE session_id = ? AND turn_id = ? AND generation = ? ORDER BY sequence LIMIT 10001")
            .bind(&identity.session_id).bind(&identity.turn_id).bind(generation as i64).fetch_all(&self.pool).await.map_err(database_error)?;
        if rows.len() > 10000
            || rows.iter().map(|(_, bytes)| *bytes).sum::<i64>() > MAX_EXECUTION_PAGE_BYTES as i64
        {
            return Err(TalosError::new(
                ErrorCode::ContextWindowExceeded,
                "Worker Turn history exceeds the bounded context read limit.",
            ));
        }
        self.read_turn_events(
            &identity.session_id,
            generation,
            rows.into_iter()
                .map(|(offset, bytes)| RecordRange { offset, bytes })
                .collect(),
        )
        .await
    }

    pub async fn terminal_events(
        &self,
        session_id: &str,
        after: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<(i64, AgentEvent)>> {
        let _reader = self.session_gate(session_id)?.read_owned().await;
        let generation = self.current_generation(session_id).await?;
        let direction = if after.is_some() { "ASC" } else { "DESC" };
        let query = format!("SELECT event_offset, body_offset, body_bytes FROM agent_events
            WHERE session_id = ? AND generation = ? AND event_offset > ? AND json_extract(settlement_json, '$.type') = 'finished'
            ORDER BY event_offset {direction} LIMIT ?");
        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(&query)
            .bind(session_id)
            .bind(generation as i64)
            .bind(after.unwrap_or_default())
            .bind(limit.clamp(1, 256) as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        let mut sequences = Vec::new();
        let mut ranges = Vec::new();
        let mut total = 0;
        for (sequence, offset, bytes) in rows {
            if bytes > agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64 {
                return Err(TalosError::new(
                    ErrorCode::ContextWindowExceeded,
                    "Worker terminal history exceeds its bounded item limit.",
                ));
            }
            total += bytes;
            if total > MAX_EXECUTION_PAGE_BYTES as i64 {
                break;
            }
            sequences.push(sequence);
            ranges.push(RecordRange { offset, bytes });
        }
        let bodies = self
            .read_turn_events(session_id, generation, ranges)
            .await?;
        let mut events: Vec<_> = sequences.into_iter().zip(bodies).collect();
        events.sort_by_key(|(seq, _)| *seq);
        Ok(events)
    }

    pub async fn memory_progress(&self, session_id: &str) -> TalosResult<u64> {
        let value: Option<i64> =
            sqlx::query_scalar("SELECT memory_processed_until FROM sessions WHERE session_id = ?")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(database_error)?;
        value
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::SessionNotFound,
                    "Worker Memory progress Session does not exist.",
                )
            })
    }

    pub async fn supplement(
        &self,
        identity: &AgentTurnRef,
    ) -> TalosResult<Option<SessionHistorySupplement>> {
        let value: Option<String> = sqlx::query_scalar("SELECT supplement_json FROM session_history_supplements WHERE session_id = ? AND turn_id = ? AND generation = (SELECT generation FROM sessions WHERE session_id = ?)")
            .bind(&identity.session_id).bind(&identity.turn_id).bind(&identity.session_id).fetch_optional(&self.pool).await.map_err(database_error)?;
        value.as_deref().map(decode).transpose()
    }
}

fn invalid_cursor() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidCursor,
        "Worker execution cursor is invalid for this Session.",
    )
}

use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageBlockContent, AgentRunMetrics, AgentTurnRef,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::turn::RecordRange;
use super::{database_error, decode, WorkerExecutionStore};

// Only metadata enters the window sort. Completed bodies are joined after the
// byte/record boundary is known. An admitted completed input may have no start.
pub(super) const MESSAGE_FACTS: &str = "WITH matching AS (
    SELECT event_offset,body_offset,body_bytes,event_kind,message_id,message_role,has_title_text
    FROM execution_events WHERE session_id=? AND turn_id=? AND generation=? AND message_id IS NOT NULL
), starts AS (
    SELECT message_id,min(event_offset) AS creation_offset
    FROM matching WHERE event_kind='messageStarted' GROUP BY message_id
), facts AS (
    SELECT e.event_offset,e.body_offset,e.body_bytes,COALESCE(starts.creation_offset,e.event_offset) AS message_position,
        e.message_role AS role,e.has_title_text
    FROM matching e LEFT JOIN starts ON starts.message_id=e.message_id
    WHERE e.event_kind='messageCompleted'
)";

/// A bounded canonical message window with its contiguous local execution coverage.
pub struct ExecutionHistoryMessages {
    pub messages: Vec<AgentMessage>,
    pub message_event_sequences: Vec<(String, i64)>,
    pub covered_until_event_seq: i64,
    pub has_more: bool,
    pub bytes: usize,
}

impl WorkerExecutionStore {
    /// Read completed bodies in canonical creation order. The progress position
    /// belongs to the durable creation fact, so late completion cannot skip a
    /// later-created Tool result or User input when resuming inside a Turn.
    pub async fn history_messages(
        &self,
        identity: &AgentTurnRef,
        after: Option<i64>,
        limit: usize,
        byte_budget: usize,
    ) -> TalosResult<ExecutionHistoryMessages> {
        let _reader = self.session_gate(&identity.session_id)?.read_owned().await;
        let generation = self.current_generation(&identity.session_id).await?;
        // Reserve the remaining bytes for required input/invocation context.
        let mut page = self
            .message_window(
                identity,
                generation,
                after,
                i64::MAX,
                limit,
                byte_budget / 2,
            )
            .await?;
        if after.is_none() {
            page.messages.reverse();
            page.message_event_sequences.reverse();
        }
        self.history_companions(identity, generation, &mut page, byte_budget, after)
            .await?;
        Ok(page)
    }

    /// Read earlier creation facts without loading companion messages. A terminal
    /// boundary starts its Turn, a message boundary resumes inside that Turn.
    pub async fn session_messages_before(
        &self,
        session: &str,
        generation: u64,
        before: i64,
        until: i64,
        limit: usize,
        mut byte_budget: usize,
    ) -> TalosResult<(Vec<(i64, AgentMessage)>, i64)> {
        let _reader = self.session_gate(session)?.read_owned().await;
        // One extra terminal supplies the next boundary even for empty Turns.
        let turns: Vec<(String, i64)> = sqlx::query_as(
            "SELECT turn_id, event_offset FROM execution_events
             WHERE session_id=?1 AND generation=?2 AND json_extract(settlement_json, '$.type')='finished'
               AND event_offset<=?4 AND event_offset<=(
                   SELECT event_offset FROM execution_events
                   WHERE session_id=?1 AND generation=?2 AND json_extract(settlement_json, '$.type')='finished'
                     AND turn_id=(SELECT turn_id FROM execution_events WHERE session_id=?1 AND generation=?2 AND event_offset=?3)
               )
             ORDER BY event_offset DESC LIMIT 17"
        ).bind(session).bind(generation as i64).bind(before).bind(until)
        .fetch_all(&self.pool).await.map_err(database_error)?;
        let mut messages = Vec::new();
        for (index, (turn, terminal)) in turns.into_iter().enumerate() {
            if index == 16
                || messages.len() >= limit
                || byte_budget < agent_protocol::MAX_EXECUTION_EVENT_BYTES
            {
                return Ok((messages, terminal));
            }
            let identity = AgentTurnRef::new(session, turn);
            let page = self
                .message_window(
                    &identity,
                    generation,
                    None,
                    before,
                    limit - messages.len(),
                    byte_budget,
                )
                .await?;
            byte_budget -= page.bytes;
            messages.extend(
                page.message_event_sequences
                    .into_iter()
                    .map(|(_, position)| position)
                    .zip(page.messages),
            );
            if page.has_more {
                let next = messages.last().ok_or_else(history_limit)?.0;
                return Ok((messages, next));
            }
        }
        Ok((messages, 0))
    }

    async fn message_window(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
        after: Option<i64>,
        before: i64,
        limit: usize,
        byte_budget: usize,
    ) -> TalosResult<ExecutionHistoryMessages> {
        let limit = limit.clamp(1, 128);
        let direction = if after.is_some() { "ASC" } else { "DESC" };
        let query = format!("{MESSAGE_FACTS}, candidates AS (
            SELECT * FROM facts WHERE message_position>? AND message_position<? ORDER BY message_position {direction} LIMIT ?
        ), bounded AS (
            SELECT *,row_number() OVER (ORDER BY message_position {direction}) AS position,sum(body_bytes) OVER (ORDER BY message_position {direction}) AS total FROM candidates
        ) SELECT message_position,CASE WHEN position<=? AND body_bytes<=? AND total<=? THEN body_offset END,body_bytes
          FROM bounded ORDER BY message_position {direction}");
        let rows: Vec<(i64, Option<i64>, i64)> = sqlx::query_as(&query)
            .bind(&identity.session_id)
            .bind(&identity.turn_id)
            .bind(generation as i64)
            .bind(after.unwrap_or_default())
            .bind(before)
            .bind((limit + 1) as i64)
            .bind(limit as i64)
            .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
            .bind(byte_budget as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        let mut page = ExecutionHistoryMessages {
            messages: Vec::new(),
            message_event_sequences: Vec::new(),
            covered_until_event_seq: after.unwrap_or_default(),
            has_more: false,
            bytes: 0,
        };
        let mut positions = Vec::new();
        let mut ranges = Vec::new();
        for (index, (position, body, bytes)) in rows.into_iter().enumerate() {
            if index == limit {
                page.has_more = true;
                break;
            }
            if bytes as usize > agent_protocol::MAX_EXECUTION_EVENT_BYTES {
                return Err(history_limit());
            }
            let Some(offset) = body else {
                page.has_more = true;
                break;
            };
            ranges.push(RecordRange { offset, bytes });
            positions.push(position);
            page.bytes += bytes as usize;
        }
        let messages = self
            .read_history_messages(identity, generation, ranges)
            .await?;
        for (position, message) in positions.into_iter().zip(messages) {
            page.message_event_sequences
                .push((message.message_id.clone(), position));
            page.messages.push(message);
            page.covered_until_event_seq = page.covered_until_event_seq.max(position);
        }
        if page.messages.is_empty() && page.has_more {
            return Err(history_limit());
        }
        Ok(page)
    }

    async fn history_companions(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
        page: &mut ExecutionHistoryMessages,
        byte_budget: usize,
        after: Option<i64>,
    ) -> TalosResult<()> {
        let Some(first) = page
            .message_event_sequences
            .iter()
            .map(|(_, position)| *position)
            .min()
        else {
            return Ok(());
        };
        let call_ids = page
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter_map(|block| match &block.content {
                AgentMessageBlockContent::ToolResult(result) => Some(result.call_id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let needs_user = !page.messages.iter().any(|message| {
            message.role == talos_agent_api::AgentMessageRole::User
                || message.blocks.iter().any(|block| {
                    matches!(
                        &block.content,
                        AgentMessageBlockContent::UserContent(_)
                            | AgentMessageBlockContent::AssistantText(_)
                    )
                })
        });
        if !needs_user && call_ids.is_empty() {
            return Ok(());
        }
        let query = format!("{MESSAGE_FACTS}, candidates AS (
            SELECT facts.* FROM facts
            WHERE message_position<? AND ((? AND message_position=(SELECT max(message_position) FROM facts WHERE role='user' AND message_position<?))
                OR EXISTS (SELECT 1 FROM agent_event_tools tool JOIN json_each(?) required ON tool.call_id=required.value
                    WHERE tool.event_offset=facts.event_offset AND tool.is_result=0))
            ORDER BY message_position DESC LIMIT 129
        ), bounded AS (
            SELECT *,row_number() OVER (ORDER BY message_position DESC) AS position,sum(body_bytes) OVER (ORDER BY message_position DESC) AS total FROM candidates
        ) SELECT message_position,CASE WHEN position<=128 AND body_bytes<=? AND total<=? THEN body_offset END,body_bytes
          FROM bounded ORDER BY message_position");
        let rows: Vec<(i64, Option<i64>, i64)> = sqlx::query_as(&query)
            .bind(&identity.session_id)
            .bind(&identity.turn_id)
            .bind(generation as i64)
            .bind(first)
            .bind(needs_user)
            .bind(first)
            .bind(super::encode(&call_ids)?)
            .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
            .bind(byte_budget.saturating_sub(page.bytes) as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        if rows.len() > 128 {
            return Err(history_limit());
        }
        let ranges = rows
            .into_iter()
            .map(|(_, offset, bytes)| {
                page.bytes += bytes as usize;
                Ok(RecordRange {
                    offset: offset.ok_or_else(history_limit)?,
                    bytes,
                })
            })
            .collect::<TalosResult<Vec<_>>>()?;
        let mut companions = self
            .read_history_messages(identity, generation, ranges)
            .await?;
        for message in &mut companions {
            if after.is_some() && !matches!(message.role, talos_agent_api::AgentMessageRole::User) {
                // Retain the matched invocation without repeating consumed text.
                message.blocks.retain(|block| matches!(&block.content, AgentMessageBlockContent::ToolCall(call) if call_ids.contains(&call.call_id.as_str())));
            }
        }
        companions.append(&mut page.messages);
        page.messages = companions;
        Ok(())
    }

    /// Inspect an exact Turn's successful Tool outcomes without transferring any
    /// message body. Callers retain their own Tool-name policy.
    pub async fn has_successful_tool_result(
        &self,
        identity: &AgentTurnRef,
        tool_names: &[&str],
    ) -> TalosResult<bool> {
        let exists: i64 = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM execution_events e JOIN agent_event_tools tool ON tool.event_offset=e.event_offset
            WHERE e.session_id=? AND e.turn_id=? AND e.generation=(SELECT generation FROM execution_sessions WHERE session_id=?)
              AND tool.successful_tool_name IN (SELECT value FROM json_each(?)))")
            .bind(&identity.session_id).bind(&identity.turn_id).bind(&identity.session_id).bind(super::encode(&tool_names)?).fetch_one(&self.pool).await.map_err(database_error)?;
        Ok(exists != 0)
    }

    pub(super) async fn read_history_messages(
        &self,
        identity: &AgentTurnRef,
        generation: u64,
        ranges: Vec<RecordRange>,
    ) -> TalosResult<Vec<AgentMessage>> {
        self.read_turn_events(&identity.session_id, generation, ranges)
            .await?
            .into_iter()
            .map(|event| match event.payload {
                AgentEventPayload::MessageCompleted(message) => Ok(message),
                _ => Err(TalosError::internal(
                    "Worker message index references another record kind.",
                )),
            })
            .collect()
    }

    /// Metrics are bounded independently from the potentially large message list.
    pub async fn history_metrics(&self, identity: &AgentTurnRef) -> TalosResult<AgentRunMetrics> {
        let row: Option<(Option<String>,)> = sqlx::query_as("SELECT CASE WHEN length(CAST(metrics_json AS BLOB))<=? THEN metrics_json END FROM turn_checkpoints WHERE session_id=? AND turn_id=? AND generation=(SELECT generation FROM execution_sessions WHERE session_id=?)")
            .bind(agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64).bind(&identity.session_id)
            .bind(&identity.turn_id).bind(&identity.session_id).fetch_optional(&self.pool).await.map_err(database_error)?;
        let (body,) =
            row.ok_or_else(|| TalosError::internal("Worker terminal checkpoint is missing."))?;
        decode(&body.ok_or_else(history_limit)?)
    }
}

fn history_limit() -> TalosError {
    TalosError::new(
        ErrorCode::ContextWindowExceeded,
        "One Worker history item exceeds the local context read budget.",
    )
}

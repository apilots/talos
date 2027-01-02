//! Read-only, committed model context for an authorized child creation.

use std::collections::HashMap;

use agent_protocol::{AgentSessionContext, ForkContext};
use talos_agent_api::{
    AgentAssistantTextPhase, AgentMessage, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentToolCallArguments, AgentTurnRef, AgentUserContent,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::super::{database_error, encode, BindingCheck, SqliteExecutionStore};
use super::RecordRange;

const MAX_FORK_MESSAGES: usize = 128;
const MAX_FORK_BYTES: usize = 1024 * 1024;
// Bound raw I/O independently from the redacted context. A single valid
// tool event can exceed MAX_FORK_BYTES before its payload is stripped.
const MAX_TURN_READ_BYTES: usize = 4 * agent_protocol::MAX_EXECUTION_PAGE_BYTES;
const MAX_FORK_TURNS: i64 = 16;

impl SqliteExecutionStore {
    /// Read the immediate source's public, completed history. The gate pins the
    /// log while the bounded projection is read and never waits for settlement.
    /// Authorization of a child source is the caller's responsibility.
    pub async fn capture_fork_context(
        &self,
        source: &AgentSessionContext,
    ) -> TalosResult<ForkContext> {
        let _reader = self.session_gate(&source.session_id)?.read_owned().await;
        let mut snapshot = self.pool.begin().await.map_err(database_error)?;
        let (generation, active) =
            Self::binding_snapshot(&mut snapshot, source, BindingCheck::History)
                .await?
                .ok_or_else(super::super::missing_session)?;
        let unavailable: bool =
            sqlx::query_scalar("SELECT retired OR read_only FROM sessions WHERE session_key=?")
                .bind(&source.session_id)
                .fetch_one(&mut *snapshot)
                .await
                .map_err(database_error)?;
        if unavailable {
            return Err(TalosError::authorization_denied());
        }
        let terminals: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT e.turn_id,e.event_offset,e.sequence,e.body_offset,e.body_bytes
             FROM execution_events e
             WHERE e.session_id=? AND e.generation=?
               AND json_extract(e.settlement_json,'$.type')='finished'
             ORDER BY e.event_offset DESC LIMIT ?",
        )
        .bind(&source.session_id)
        .bind(generation as i64)
        .bind(MAX_FORK_TURNS)
        .fetch_all(&mut *snapshot)
        .await
        .map_err(database_error)?;
        let active_sequence: Option<i64> = if let Some(turn) = active.as_ref() {
            Some(
                sqlx::query_scalar(
                    "SELECT last_sequence FROM turn_checkpoints
                     WHERE session_id=? AND generation=? AND turn_id=?",
                )
                .bind(&source.session_id)
                .bind(generation as i64)
                .bind(turn)
                .fetch_optional(&mut *snapshot)
                .await
                .map_err(database_error)?
                .ok_or_else(|| TalosError::internal("Active Turn checkpoint is missing."))?,
            )
        } else {
            None
        };
        snapshot.commit().await.map_err(database_error)?;

        let mut cut = None;
        let mut groups = Vec::new();
        let mut remaining_bytes = MAX_FORK_BYTES;
        let mut remaining_messages = MAX_FORK_MESSAGES;

        if let (Some(turn), Some(sequence)) = (active.as_ref(), active_sequence) {
            let identity = AgentTurnRef::new(&source.session_id, turn);
            // The gate prevents a newer checkpoint from replacing this captured
            // sequence while the reducer replays its committed records.
            let checkpoint = self
                .checkpoint_at_locked(
                    &identity,
                    generation,
                    Some(
                        u64::try_from(sequence)
                            .map_err(|_| TalosError::internal("Invalid committed sequence."))?,
                    ),
                )
                .await?
                .ok_or_else(|| TalosError::internal("Active Turn checkpoint is missing."))?;
            if i64::try_from(checkpoint.last_sequence).ok() != Some(sequence) {
                return Err(TalosError::internal(
                    "Active Turn checkpoint changed during capture.",
                ));
            }
            let safe = safe_groups(checkpoint.messages);
            let (safe, bytes) = take_recent_groups(safe, remaining_messages, remaining_bytes)?;
            let ids = safe
                .iter()
                .flatten()
                .map(|message| message.message_id.as_str())
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                let last: Option<i64> = sqlx::query_scalar(
                    "SELECT MAX(sequence) FROM execution_events
                     WHERE session_id=? AND generation=? AND turn_id=? AND sequence<=?
                       AND event_kind='messageCompleted' AND message_id IN (SELECT value FROM json_each(?))",
                )
                .bind(&source.session_id)
                .bind(generation as i64)
                .bind(turn)
                .bind(sequence)
                .bind(encode(&ids)?)
                .fetch_one(&self.pool)
                .await
                .map_err(database_error)?;
                let last = last
                    .ok_or_else(|| TalosError::internal("Committed message index is missing."))?;
                cut = Some((
                    AgentTurnRef::new(&source.session_id, turn),
                    u64::try_from(last)
                        .map_err(|_| TalosError::internal("Invalid committed sequence."))?,
                ));
                remaining_bytes -= bytes;
                remaining_messages -= safe.iter().map(Vec::len).sum::<usize>();
                groups.push(safe);
            }
        }

        for (turn, offset, sequence, body_offset, body_bytes) in terminals {
            if remaining_messages == 0 || remaining_bytes < 1024 {
                break;
            }
            // Reading the terminal record detects a missing or corrupt log even
            // when the Turn has no public completed messages.
            let terminal = self
                .read_turn_event(
                    &source.session_id,
                    generation,
                    RecordRange {
                        offset: body_offset,
                        bytes: body_bytes,
                    },
                )
                .await?;
            if terminal.identity != AgentTurnRef::new(&source.session_id, &turn)
                || i64::try_from(terminal.sequence).ok() != Some(sequence)
                || !terminal.payload.is_terminal()
            {
                return Err(TalosError::internal("Invalid committed terminal record."));
            }
            let identity = AgentTurnRef::new(&source.session_id, &turn);
            let mut page = self
                .message_window(
                    &identity,
                    generation,
                    None,
                    offset.saturating_add(1),
                    remaining_messages,
                    MAX_TURN_READ_BYTES,
                )
                .await?;
            page.messages.reverse();
            // A window can start inside a tool exchange. Drop the leading
            // orphan results before validating complete groups.
            if page.has_more {
                let start = page
                    .messages
                    .iter()
                    .position(|message| message.role != AgentMessageRole::Tool)
                    .unwrap_or(page.messages.len());
                page.messages.drain(..start);
            }
            let safe = safe_groups(page.messages);
            let (safe, bytes) = take_recent_groups(safe, remaining_messages, remaining_bytes)?;
            if safe.is_empty() {
                continue;
            }
            if cut.is_none() {
                cut = Some((
                    AgentTurnRef::new(&source.session_id, &turn),
                    u64::try_from(sequence)
                        .map_err(|_| TalosError::internal("Invalid terminal sequence."))?,
                ));
            }
            remaining_bytes -= bytes;
            remaining_messages -= safe.iter().map(Vec::len).sum::<usize>();
            groups.push(safe);
        }
        let (source_turn, last_sequence) = cut.ok_or_else(|| {
            TalosError::new(ErrorCode::InvalidRequest, "Parent context is not ready.")
        })?;
        let own = groups
            .into_iter()
            .rev()
            .flatten()
            .flatten()
            .collect::<Vec<_>>();
        // The immutable inherited record cannot change within this generation.
        // Release the gate before calling the public reader to avoid reentrant
        // acquisition when a writer is queued.
        drop(_reader);
        let mut combined = safe_groups(self.fork_messages(&source.session_id).await?);
        combined.extend(safe_groups(own));
        let (combined, _) = take_recent_groups(combined, MAX_FORK_MESSAGES, MAX_FORK_BYTES)?;
        Ok(ForkContext {
            source: source_turn,
            generation,
            last_sequence,
            messages: combined.into_iter().flatten().collect(),
        })
    }
}

// A group is a complete public message, or a complete set of Tool calls and
// their matching results. Never publish a group until every call has a result.
fn safe_groups(messages: Vec<AgentMessage>) -> Vec<Vec<AgentMessage>> {
    let mut groups = Vec::new();
    let mut pending = Vec::new();
    let mut calls = HashMap::new();
    let mut shareable = true;
    for mut message in messages {
        if message.is_subagent_report() {
            continue;
        }
        // The kernel keeps one agent message open across tool rounds. Only
        // settled calls can cross this boundary, and only with their results.
        let open_agent = message.role == AgentMessageRole::Agent
            && message.status == AgentMessageStatus::InProgress;
        if open_agent {
            message.blocks.retain(|block| {
                matches!(block.content, AgentMessageBlockContent::ToolCall(_))
                    && matches!(
                        block.status,
                        AgentMessageBlockStatus::Completed | AgentMessageBlockStatus::Failed
                    )
            });
            if message.blocks.is_empty() {
                break;
            }
        }
        // A failed tool exchange is settled. The kernel marks both the call
        // block and its result failed, even when the turn later succeeds.
        let failed_tool =
            message.role == AgentMessageRole::Tool && message.status == AgentMessageStatus::Failed;
        if (message.status != AgentMessageStatus::Completed && !failed_tool && !open_agent)
            || message
                .blocks
                .iter()
                .any(|block| match (&block.status, &block.content) {
                    (AgentMessageBlockStatus::Completed, _) => false,
                    (AgentMessageBlockStatus::Failed, AgentMessageBlockContent::ToolCall(_)) => {
                        false
                    }
                    (
                        AgentMessageBlockStatus::Failed,
                        AgentMessageBlockContent::ToolResult(result),
                    ) => !result.is_error,
                    _ => true,
                })
        {
            break;
        }
        message
            .blocks
            .retain_mut(|block| match (&message.role, &mut block.content) {
                (
                    AgentMessageRole::User,
                    AgentMessageBlockContent::UserContent(AgentUserContent::Text { .. }),
                ) => true,
                (
                    AgentMessageRole::User,
                    AgentMessageBlockContent::UserContent(AgentUserContent::File { file_id }),
                ) => {
                    // An empty ID denotes a reference-only attachment.
                    file_id.clear();
                    true
                }
                (AgentMessageRole::Agent, AgentMessageBlockContent::AssistantText(text)) => {
                    matches!(
                        text.phase,
                        AgentAssistantTextPhase::Commentary | AgentAssistantTextPhase::FinalAnswer
                    )
                }
                (AgentMessageRole::Agent, AgentMessageBlockContent::ToolCall(call)) => {
                    if !matches!(call.arguments, AgentToolCallArguments::Complete { .. })
                        || calls
                            .insert(call.call_id.clone(), call.name.clone())
                            .is_some()
                    {
                        shareable = false;
                    }
                    call.arguments = AgentToolCallArguments::Complete {
                        value: serde_json::json!({}).into(),
                    };
                    call.progress.clear();
                    true
                }
                (AgentMessageRole::Tool, AgentMessageBlockContent::ToolResult(result)) => {
                    if calls.remove(&result.call_id).as_deref() != Some(result.tool_name.as_str()) {
                        shareable = false;
                    }
                    // Retain the outcome without the potentially sensitive payload.
                    result.content.clear();
                    result.metrics = None;
                    true
                }
                _ => false,
            });
        if !message.blocks.is_empty() {
            pending.push(message);
        }
        if calls.is_empty() {
            if shareable && !pending.is_empty() {
                groups.push(std::mem::take(&mut pending));
            } else {
                pending.clear();
            }
            shareable = true;
        }
    }
    groups
}

fn take_recent_groups(
    groups: Vec<Vec<AgentMessage>>,
    mut messages: usize,
    mut bytes: usize,
) -> TalosResult<(Vec<Vec<AgentMessage>>, usize)> {
    let initial_bytes = bytes;
    let mut selected = Vec::new();
    for group in groups.into_iter().rev() {
        let size = encode(&group)?.len();
        if group.len() > messages || size > bytes {
            break;
        }
        messages -= group.len();
        bytes -= size;
        selected.push(group);
    }
    selected.reverse();
    Ok((selected, initial_bytes - bytes))
}

#[cfg(test)]
#[path = "fork_history_tests.rs"]
mod tests;

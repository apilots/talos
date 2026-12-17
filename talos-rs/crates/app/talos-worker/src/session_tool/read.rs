//! Bounded chronological projection of completed Turns. Never feed companion
//! context, reasoning, Tool arguments or Tool output back to the caller.
use super::{caller_generation, result_fits, MAX_SESSION_RESULT_BYTES};
use crate::execution_history::WorkerExecutionHistory;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_agent::{SessionHistoryReadParams, SessionHistoryReader, SessionHistoryWindow};
use talos_agent_api::{
    AgentAssistantTextPhase, AgentMessage, AgentMessageBlockContent, AgentMessageRole,
    AgentRunResult,
};
use talos_agent_store::WorkerExecutionStore;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentTurnRef, AgentUserContent, SessionToolReadItem, SessionToolReadRequest,
    SessionToolReadResult, SessionToolReadRole,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    after: i64,
    until: i64,
    checksum: String,
}

fn invalid_cursor() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidCursor,
        "Session read cursor is invalid or stale.",
    )
}

fn over_budget() -> TalosError {
    TalosError::new(
        ErrorCode::ToolExecutionFailed,
        "Session message reference exceeds the tool output budget.",
    )
}

impl Cursor {
    // A cursor is a pagination hint. Recheck access independently of this
    // checksum on every request, including direct lookups by Session ID.
    fn checksum(&self, scope: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(
            Sha256::new()
                .chain_update(scope)
                .chain_update(self.after.to_be_bytes())
                .chain_update(self.until.to_be_bytes())
                .finalize(),
        )
    }

    fn encode(&mut self, scope: &[u8]) -> TalosResult<Option<String>> {
        if self.after >= self.until {
            return Ok(None);
        }
        self.checksum = self.checksum(scope);
        let bytes = serde_json::to_vec(self)
            .map_err(|e| TalosError::internal_with_source("Encode Session read cursor.", e))?;
        Ok(Some(URL_SAFE_NO_PAD.encode(bytes)))
    }

    fn resume(raw: Option<&str>, scope: &[u8], until: i64) -> TalosResult<Self> {
        let Some(raw) = raw else {
            return Ok(Self {
                after: 0,
                checksum: String::new(),
                until,
            });
        };
        if raw.len() > MAX_SESSION_RESULT_BYTES {
            return Err(invalid_cursor());
        }
        let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| invalid_cursor())?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
        if cursor.checksum != cursor.checksum(scope)
            || cursor.after <= 0
            || cursor.after >= cursor.until
            || cursor.until > until
        {
            return Err(invalid_cursor());
        }
        Ok(cursor)
    }
}

pub(super) async fn read_session(
    store: &Arc<WorkerExecutionStore>,
    request: SessionToolReadRequest,
) -> TalosResult<SessionToolReadResult> {
    let caller = caller_generation(store, &request.caller, &request.user_id).await?;
    let target = store
        .primary_session_history_state(&request.session_id, &request.user_id)
        .await?;
    let scope = serde_json::to_vec(&(
        "session-read-v1",
        &request.user_id,
        &request.caller.session_id,
        caller,
        &request.session_id,
        target.generation,
    ))
    .map_err(|e| TalosError::internal_with_source("Encode Session read scope.", e))?;
    let mut cursor = Cursor::resume(request.cursor.as_deref(), &scope, target.completed_until)?;
    let limit = request.limit.unwrap_or(50).clamp(1, 100);
    let mut page = SessionToolReadResult {
        data: Vec::new(),
        next_cursor: None,
        active_turn: target
            .active_turn_id
            .map(|id| AgentTurnRef::new(&request.session_id, id)),
    };
    if cursor.after == cursor.until {
        return Ok(page);
    }
    if request.cursor.is_some()
        && !store
            .is_history_cursor(
                &request.session_id,
                target.generation,
                cursor.after,
                cursor.until,
            )
            .await?
    {
        return Err(invalid_cursor());
    }
    let turns = WorkerExecutionHistory(store.clone())
        .read(SessionHistoryReadParams {
            session_id: request.session_id.clone(),
            window: SessionHistoryWindow::OldestAfter {
                completed_event_seq: cursor.after,
            },
            limit: 16,
            message_limit: limit.max(16),
            exclude_delivery_inputs: false,
        })
        .await;
    // The history reader releases its locks between windows. Discard a page
    // if the target was cleared or retired during the read.
    let current = store
        .primary_session_history_state(&request.session_id, &request.user_id)
        .await?;
    if current.generation != target.generation {
        return Err(if request.cursor.is_some() {
            invalid_cursor()
        } else {
            TalosError::new(
                ErrorCode::ToolExecutionFailed,
                "Session history changed during the read. Retry the request.",
            )
        });
    }
    let turns = turns?;
    page.active_turn = current
        .active_turn_id
        .map(|id| AgentTurnRef::new(&request.session_id, id));
    // Fold hidden facts and terminal markers into the preceding visible item.
    // This keeps byte accounting exact even at the final cursor boundary.
    let mut projected = Vec::new();
    let mut covered = cursor.after;
    for window in turns {
        if window.turn.completed_event_seq > cursor.until {
            break;
        }
        let messages = match window.turn.result {
            AgentRunResult::Completed(output) => output.messages,
            AgentRunResult::Failed(failure) => failure.messages,
        };
        // Only new creation facts carry positions. The history reader may
        // prepend earlier User and Tool-call companions for other consumers.
        for (id, position) in window.message_event_sequences {
            let message = messages
                .iter()
                .find(|m| m.message_id == id)
                .ok_or_else(|| TalosError::internal("Missing canonical Session message."))?;
            if let Some(item) = project(&window.turn.identity, message) {
                projected.push((covered, item));
            }
            covered = position;
        }
        covered = window.covered_until_event_seq;
    }
    if covered <= cursor.after && request.cursor.is_some() {
        return Err(invalid_cursor());
    }
    if covered <= cursor.after {
        return Err(TalosError::internal(
            "Session history window made no progress.",
        ));
    }
    let mut items = projected.into_iter().peekable();
    cursor.after = covered;
    while let Some((before, item)) = items.next() {
        cursor.after = items.peek().map_or(covered, |(before, _)| *before);
        page.next_cursor = cursor.encode(&scope)?;
        page.data.push(item);
        if !result_fits(&page, request.max_output_bytes)? {
            if page.data.len() > 1 {
                page.data.pop();
                cursor.after = before;
            } else {
                truncate(&mut page, request.max_output_bytes)?;
            }
            break;
        }
        if page.data.len() == limit {
            break;
        }
    }
    page.next_cursor = cursor.encode(&scope)?;
    if !result_fits(&page, request.max_output_bytes)? {
        return Err(over_budget());
    }
    Ok(page)
}

fn project(turn: &AgentTurnRef, message: &AgentMessage) -> Option<SessionToolReadItem> {
    let role = match message.role {
        AgentMessageRole::User => SessionToolReadRole::User,
        AgentMessageRole::Agent => SessionToolReadRole::Agent,
        _ => return None,
    };
    let mut text = String::new();
    for block in &message.blocks {
        let part = match (message.role, &block.content) {
            (
                AgentMessageRole::User,
                AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }),
            ) => text,
            (AgentMessageRole::Agent, AgentMessageBlockContent::AssistantText(content))
                if content.phase != AgentAssistantTextPhase::Pending =>
            {
                &content.text
            }
            _ => continue,
        };
        text.push_str(part);
    }
    if text.is_empty() {
        return None;
    }
    Some(SessionToolReadItem {
        turn: turn.clone(),
        message_id: message.message_id.clone(),
        role,
        text,
        truncated: false,
    })
}

// Search UTF-8 boundaries using the actual escaped JSON and model envelope.
fn truncate(page: &mut SessionToolReadResult, budget: usize) -> TalosResult<()> {
    let original = std::mem::take(&mut page.data[0].text);
    page.data[0].truncated = true;
    let ends: Vec<_> = original
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|n| *n < original.len() && *n <= MAX_SESSION_RESULT_BYTES)
        .collect();
    let mut low = 0;
    let mut high = ends.len();
    while low < high {
        let mid = (low + high) / 2;
        page.data[0].text = original[..ends[mid]].to_owned();
        if result_fits(page, budget)? {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == 0 {
        return Err(over_budget());
    }
    page.data[0].text = original[..ends[low - 1]].to_owned();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use talos_tools::{tools::session::session_model_envelope_bytes, ToolOutputPayload};

    #[test]
    fn truncation_must_remove_text_even_when_the_boolean_saves_one_byte() {
        let mut page = SessionToolReadResult {
            active_turn: None,
            next_cursor: None,
            data: vec![SessionToolReadItem {
                turn: AgentTurnRef::new("target", "turn"),
                message_id: "msg".into(),
                role: SessionToolReadRole::Agent,
                text: "abc".into(),
                truncated: false,
            }],
        };
        let payload = ToolOutputPayload::success_json(&page, "test").unwrap();
        let budget = session_model_envelope_bytes(&payload).unwrap() - 1;
        truncate(&mut page, budget).unwrap();
        assert!(page.data[0].truncated);
        assert_eq!(page.data[0].text, "ab");
        assert!(result_fits(&page, budget).unwrap());
    }
}

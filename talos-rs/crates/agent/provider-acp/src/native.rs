//! Read-only native messages and exact native forks. Neither path emits Talos events.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema::{self, ContentBlock, SessionUpdate};
use agent_protocol::MAX_EXECUTION_PAGE_BYTES;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::NativeHistoryMessage;

use crate::binding::Binding;
use crate::connection::Handle;

fn bound(path: &Path) -> AgentResult<Binding> {
    Binding::load(path)?.ok_or_else(|| {
        TalosError::new(
            ErrorCode::ResourceNotFound,
            "No ACP binding for this Session",
        )
    })
}

pub(crate) async fn history(
    handle: &Handle,
    path: &Path,
) -> AgentResult<Vec<NativeHistoryMessage>> {
    let binding = bound(path)?;
    // Reserve one tag and up to three length bytes for each field in the
    // bounded activity response, including the enclosing history and messages.
    const FIELD_OVERHEAD: usize = 4;
    let mut bytes = FIELD_OVERHEAD;
    let mut messages: Vec<NativeHistoryMessage> = Vec::new();
    let mut anonymous_role = None;
    // ACP message IDs are unique only within a message type.
    let mut positions = HashMap::new();
    fn snapshot(content: &MaybeUndefined<Vec<ContentBlock>>) -> (bool, &[ContentBlock]) {
        (
            !content.is_undefined(),
            content.value().map(Vec::as_slice).unwrap_or_default(),
        )
    }
    let project = |update: SessionUpdate| {
        // Keep draining through the response and close even on overflow.
        if bytes > MAX_EXECUTION_PAGE_BYTES {
            return;
        }
        let (role, id, (replace, content)) = match &update {
            SessionUpdate::UserMessageChunk(c) => (
                "user",
                &c.message_id,
                (false, std::slice::from_ref(&c.content)),
            ),
            SessionUpdate::AgentMessageChunk(c) => (
                "assistant",
                &c.message_id,
                (false, std::slice::from_ref(&c.content)),
            ),
            SessionUpdate::AgentThoughtChunk(c) => (
                "reasoning",
                &c.message_id,
                (false, std::slice::from_ref(&c.content)),
            ),
            SessionUpdate::SessionMessageChunk(c) => (
                "session",
                &c.message_id,
                (false, std::slice::from_ref(&c.content)),
            ),
            SessionUpdate::UserMessage(m) => ("user", &m.message_id, snapshot(&m.content)),
            SessionUpdate::AgentMessage(m) => ("assistant", &m.message_id, snapshot(&m.content)),
            SessionUpdate::AgentThought(m) => ("reasoning", &m.message_id, snapshot(&m.content)),
            SessionUpdate::SessionMessage(m) => ("session", &m.message_id, snapshot(&m.content)),
            _ => return,
        };
        // V1 chunks can omit their ID. Only join adjacent chunks of the
        // same role. A display ID is never used as a native fork cursor.
        let index = if id.0.is_empty() {
            if anonymous_role == Some(role) {
                messages.len() - 1
            } else {
                anonymous_role = Some(role);
                messages.len()
            }
        } else {
            anonymous_role = None;
            *positions
                .entry((role, id.clone()))
                .or_insert(messages.len())
        };
        if index == messages.len() {
            let id = if id.0.is_empty() {
                format!("anonymous-{index}")
            } else {
                id.to_string()
            };
            bytes += 4 * FIELD_OVERHEAD + id.len() + role.len();
            if bytes > MAX_EXECUTION_PAGE_BYTES {
                return;
            }
            messages.push(NativeHistoryMessage {
                id,
                role: role.into(),
                text: String::new(),
            });
        }
        let text = &mut messages[index].text;
        if replace {
            bytes -= text.len();
            *text = String::new();
        }
        for block in content {
            let value = crate::output::content_text(block).unwrap_or_else(|| {
                match block {
                    ContentBlock::Image(_) => "[image]",
                    ContentBlock::Audio(_) => "[audio]",
                    ContentBlock::Resource(_) => "[embedded resource]",
                    _ => "[unsupported content]",
                }
                .into()
            });
            bytes += value.len();
            if bytes > MAX_EXECUTION_PAGE_BYTES {
                return;
            }
            text.push_str(&value);
        }
    };
    handle
        .replay(&binding.session_id, &binding.cwd, project)
        .await?;
    if bytes > MAX_EXECUTION_PAGE_BYTES {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Native history exceeds the Session activity size limit.",
        ));
    }
    for message in &mut messages {
        if message.role == "user" {
            crate::prompt::strip_workspace(&mut message.text);
        }
    }
    Ok(messages)
}

/// Only an assistant message at the end of the Turn can be used as an After anchor.
#[derive(Default)]
pub(crate) struct TurnBoundary {
    seen: HashSet<schema::MessageId>,
    last: Option<schema::MessageId>,
}

impl TurnBoundary {
    pub(crate) fn observe(&mut self, update: &SessionUpdate) {
        let message = match update {
            SessionUpdate::AgentMessage(m) => &m.message_id,
            SessionUpdate::AgentMessageChunk(c) => &c.message_id,
            SessionUpdate::SessionMessage(_)
            | SessionUpdate::SessionMessageChunk(_)
            | SessionUpdate::AgentThought(_)
            | SessionUpdate::AgentThoughtChunk(_)
            | SessionUpdate::UserMessage(_)
            | SessionUpdate::UserMessageChunk(_)
            | SessionUpdate::ToolCallContentChunk(_)
            | SessionUpdate::ToolCallUpdate(_)
            | SessionUpdate::CompactionUpdate(_)
            | SessionUpdate::CompactionSummaryChunk(_) => {
                self.last = None;
                return;
            }
            _ => return,
        };
        if message.0.is_empty() {
            self.last = None;
            return;
        }
        // Updating a prior message does not move it past a later tool or message.
        if self.seen.insert(message.clone()) {
            self.last = Some(message.clone());
        }
    }

    pub(crate) fn record(&self, binding: &mut Binding, turn: &str) -> bool {
        if let Some(id) = &self.last {
            binding.turn_ends.insert(turn.to_owned(), id.to_string());
            return true;
        }
        false
    }
}

async fn fork_cursor(
    handle: &Handle,
    binding: &Binding,
    message: &str,
) -> AgentResult<Option<schema::CursorId>> {
    let mut cursors = HashMap::new();
    let observe = |update| {
        let SessionUpdate::CursorUpdate(cursor) = update else {
            return;
        };
        if cursor.cursor_id.0.is_empty() {
            return;
        }
        if let Some(anchor) = cursor.anchor {
            if matches!(anchor, schema::CursorAnchor::AgentMessage(ref m)
                if m.message_id.0.as_ref() == message && m.position == schema::CursorAnchorPosition::After)
            {
                cursors.entry(cursor.cursor_id.clone()).or_insert(false);
            } else {
                cursors.remove(&cursor.cursor_id);
            }
        }
        if let Some(enabled) = cursors.get_mut(&cursor.cursor_id) {
            if !cursor.capabilities.is_undefined() {
                *enabled = cursor
                    .capabilities
                    .value()
                    .is_some_and(|c| c.fork.is_some());
            }
        }
    };
    handle
        .replay(&binding.session_id, &binding.cwd, observe)
        .await?;
    Ok(cursors
        .into_iter()
        .find_map(|(id, enabled)| enabled.then_some(id)))
}

pub(crate) async fn fork(
    handle: &Handle,
    source: &Path,
    target: &Path,
    at_turn_id: &str,
    instructions: Option<String>,
) -> AgentResult<()> {
    let binding = bound(source)?;
    let origin = (binding.session_id.clone(), at_turn_id.to_owned());
    if let Some(existing) = Binding::load(target)? {
        if existing.forked_from.as_ref() == Some(&origin) {
            return Ok(());
        }
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Target Session already has an ACP binding",
        ));
    }
    let unsupported = || {
        TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP Agent has no fork cursor at this Turn boundary",
        )
    };
    let message = binding.turn_ends.get(at_turn_id).ok_or_else(unsupported)?;
    let cursor = fork_cursor(handle, &binding, message)
        .await?
        .ok_or_else(unsupported)?;
    let id = handle
        .fork(&binding.session_id, &binding.cwd, cursor, instructions)
        .await?;
    if id.is_empty() || id == origin.0 {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "ACP fork did not return a new Session ID",
        ));
    }
    let mut child = Binding::new(binding.cwd, id);
    child.restore_mode = binding.restore_mode;
    child.forked_from = Some(origin);
    child.create(target)
}

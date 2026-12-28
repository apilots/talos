//! Read-only native messages and exact native forks. Neither path emits Talos events.

use std::collections::{BTreeMap, HashMap, HashSet};

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema::{self, ContentBlock, SessionUpdate};
use agent_protocol::MAX_EXECUTION_PAGE_BYTES;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::NativeHistoryMessage;

use crate::binding::{AcpBindingKey, AcpBindingStore, Binding};
use crate::connection::Handle;

async fn bound(store: &dyn AcpBindingStore, key: &AcpBindingKey) -> AgentResult<Binding> {
    Binding::load(store, key).await?.ok_or_else(|| {
        TalosError::new(
            ErrorCode::ResourceNotFound,
            "No ACP binding for this Session",
        )
    })
}

// Reserve one tag and up to three length bytes for each field in the
// bounded activity response, including the enclosing history and messages.
const FIELD_OVERHEAD: usize = 4;

struct HistoryCollector {
    bytes: usize,
    messages: Vec<NativeHistoryMessage>,
    anonymous_role: Option<&'static str>,
    // ACP message IDs are unique only within a message type.
    positions: HashMap<(&'static str, schema::MessageId), usize>,
}

impl Default for HistoryCollector {
    fn default() -> Self {
        Self {
            bytes: FIELD_OVERHEAD,
            messages: Vec::new(),
            anonymous_role: None,
            positions: HashMap::new(),
        }
    }
}

type MessageFragment<'a> = (
    &'static str,
    &'a schema::MessageId,
    (bool, &'a [ContentBlock]),
);

fn message_fragment(update: &SessionUpdate) -> Option<MessageFragment<'_>> {
    fn snapshot(content: &MaybeUndefined<Vec<ContentBlock>>) -> (bool, &[ContentBlock]) {
        (
            !content.is_undefined(),
            content.value().map(Vec::as_slice).unwrap_or_default(),
        )
    }
    Some(match update {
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
        _ => return None,
    })
}

impl HistoryCollector {
    fn observe(&mut self, update: SessionUpdate) {
        // Keep draining through the response and close even on overflow.
        if self.bytes > MAX_EXECUTION_PAGE_BYTES {
            return;
        }
        let Some((role, id, (replace, content))) = message_fragment(&update) else {
            return;
        };
        // V1 chunks can omit their ID. Only join adjacent chunks of the
        // same role. A display ID is never used as a native fork cursor.
        let index = if id.0.is_empty() {
            if self.anonymous_role == Some(role) {
                self.messages.len() - 1
            } else {
                self.anonymous_role = Some(role);
                self.messages.len()
            }
        } else {
            self.anonymous_role = None;
            *self
                .positions
                .entry((role, id.clone()))
                .or_insert(self.messages.len())
        };
        if index == self.messages.len() {
            let id = if id.0.is_empty() {
                format!("anonymous-{index}")
            } else {
                id.to_string()
            };
            self.bytes += 4 * FIELD_OVERHEAD + id.len() + role.len();
            if self.bytes > MAX_EXECUTION_PAGE_BYTES {
                return;
            }
            self.messages.push(NativeHistoryMessage {
                id,
                role: role.into(),
                text: String::new(),
            });
        }
        let text = &mut self.messages[index].text;
        if replace {
            self.bytes -= text.len();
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
            self.bytes += value.len();
            if self.bytes > MAX_EXECUTION_PAGE_BYTES {
                return;
            }
            text.push_str(&value);
        }
    }

    fn finish(mut self) -> AgentResult<Vec<NativeHistoryMessage>> {
        if self.bytes > MAX_EXECUTION_PAGE_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Native history exceeds the Session activity size limit.",
            ));
        }
        for message in &mut self.messages {
            if message.role == "user" {
                crate::prompt::strip_workspace(&mut message.text);
            }
        }
        Ok(self.messages)
    }
}

pub(crate) async fn history(
    handle: &Handle,
    store: &dyn AcpBindingStore,
    key: &AcpBindingKey,
) -> AgentResult<Vec<NativeHistoryMessage>> {
    let binding = bound(store, key).await?;
    if binding.fresh {
        return Ok(vec![]);
    }
    if binding.moving_to.is_some() {
        return Err(uncertain());
    }
    let mut collector = HistoryCollector::default();
    handle
        .replay(&binding.session_id, &binding.cwd, |update| {
            collector.observe(update);
        })
        .await?;
    collector.finish()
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

#[derive(Default)]
struct CursorRecord {
    anchor: Option<schema::CursorAnchor>,
    forkable: bool,
    ambiguous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Adjacency {
    BeforeTarget,
    AtTarget,
    ProvenUser(String),
    Invalidated,
}

/// Proves strict adjacency between target `AgentMessage(M)` and the next
/// `UserMessage(U)` across a full replay stream before resolving cursors.
struct ForkCursorResolver<'a> {
    target_message: &'a str,
    adjacency: Adjacency,
    duplicate_target: bool,
    cursors: BTreeMap<String, (schema::CursorId, CursorRecord)>,
}

impl<'a> ForkCursorResolver<'a> {
    fn new(target_message: &'a str) -> Self {
        Self {
            target_message,
            adjacency: Adjacency::BeforeTarget,
            duplicate_target: false,
            cursors: BTreeMap::new(),
        }
    }

    fn observe(&mut self, update: &SessionUpdate) {
        if let SessionUpdate::CursorUpdate(cursor) = update {
            if cursor.cursor_id.0.is_empty() {
                return;
            }
            let (_, record) = self
                .cursors
                .entry(cursor.cursor_id.0.to_string())
                .or_insert_with(|| (cursor.cursor_id.clone(), CursorRecord::default()));
            if let Some(anchor) = &cursor.anchor {
                if record.anchor.is_none() {
                    record.anchor = Some(anchor.clone());
                } else if record.anchor.as_ref() != Some(anchor) {
                    record.ambiguous = true;
                }
            }
            if !cursor.capabilities.is_undefined() {
                record.forkable = cursor
                    .capabilities
                    .value()
                    .is_some_and(|c| c.fork.is_some());
            }
            return;
        }
        match update {
            SessionUpdate::AgentMessage(m) => self.observe_agent(&m.message_id),
            SessionUpdate::AgentMessageChunk(c) => self.observe_agent(&c.message_id),
            SessionUpdate::UserMessage(u) => self.observe_user(&u.message_id),
            SessionUpdate::UserMessageChunk(c) => self.observe_user(&c.message_id),
            SessionUpdate::AgentThought(_)
            | SessionUpdate::AgentThoughtChunk(_)
            | SessionUpdate::SessionMessage(_)
            | SessionUpdate::SessionMessageChunk(_)
            | SessionUpdate::ToolCallUpdate(_)
            | SessionUpdate::ToolCallContentChunk(_)
            | SessionUpdate::CompactionUpdate(_)
            | SessionUpdate::CompactionSummaryChunk(_) => {
                if matches!(self.adjacency, Adjacency::AtTarget) {
                    self.adjacency = Adjacency::Invalidated;
                }
            }
            _ => {}
        }
    }

    fn observe_agent(&mut self, id: &schema::MessageId) {
        let is_target = !self.target_message.is_empty() && id.0.as_ref() == self.target_message;
        match self.adjacency {
            Adjacency::BeforeTarget => {
                if is_target {
                    self.adjacency = Adjacency::AtTarget;
                }
            }
            Adjacency::AtTarget => {
                if !is_target {
                    self.adjacency = Adjacency::Invalidated;
                }
            }
            Adjacency::ProvenUser(_) | Adjacency::Invalidated => {
                if is_target {
                    self.duplicate_target = true;
                    self.adjacency = Adjacency::Invalidated;
                }
            }
        }
    }

    fn observe_user(&mut self, id: &schema::MessageId) {
        if matches!(self.adjacency, Adjacency::AtTarget) {
            if id.0.is_empty() {
                self.adjacency = Adjacency::Invalidated;
            } else {
                self.adjacency = Adjacency::ProvenUser(id.0.to_string());
            }
        }
    }

    fn resolve(self) -> Option<schema::CursorId> {
        if self.target_message.is_empty() || self.duplicate_target {
            return None;
        }
        let proven_user = match &self.adjacency {
            Adjacency::ProvenUser(id) => Some(id.as_str()),
            _ => None,
        };
        let mut after_matches = Vec::new();
        let mut before_matches = Vec::new();
        for (_, (id, record)) in self.cursors {
            if record.ambiguous || !record.forkable {
                continue;
            }
            match &record.anchor {
                Some(schema::CursorAnchor::AgentMessage(m))
                    if m.message_id.0.as_ref() == self.target_message
                        && m.position == schema::CursorAnchorPosition::After =>
                {
                    after_matches.push(id);
                }
                Some(schema::CursorAnchor::UserMessage(u))
                    if proven_user == Some(u.message_id.0.as_ref())
                        && u.position == schema::CursorAnchorPosition::Before =>
                {
                    before_matches.push(id);
                }
                _ => {}
            }
        }
        if after_matches.len() == 1 {
            return after_matches.into_iter().next();
        }
        if after_matches.is_empty() && before_matches.len() == 1 {
            return before_matches.into_iter().next();
        }
        None
    }
}

async fn fork_cursor(
    handle: &Handle,
    binding: &Binding,
    message: &str,
) -> AgentResult<Option<schema::CursorId>> {
    let mut resolver = ForkCursorResolver::new(message);
    handle
        .replay(&binding.session_id, &binding.cwd, |update| {
            resolver.observe(&update);
        })
        .await?;
    Ok(resolver.resolve())
}

mod relocation;
use relocation::uncertain;
pub(crate) use relocation::{load_transcript, move_boundary, move_fork};

// A move records the same boundary in the old and new transcripts.
// Prefer the live copy, then the most recent archived copy.
fn select_fork_source(binding: &mut Binding, at_turn_id: &str) {
    if binding.turn_ends.contains_key(at_turn_id) {
        return;
    }
    if let Some(segment) = binding
        .segments
        .iter()
        .rev()
        .find(|s| s.turn_ends.contains_key(at_turn_id))
    {
        binding.session_id = segment.session_id.clone();
        binding.cwd = segment.cwd.clone();
        binding.turn_ends = segment.turn_ends.clone();
    }
}

pub(crate) async fn fork(
    handle: &Handle,
    store: &dyn AcpBindingStore,
    source: &AcpBindingKey,
    target: &AcpBindingKey,
    at_turn_id: &str,
) -> AgentResult<()> {
    let mut binding = bound(store, source).await?;
    if binding.moving_to.is_some() {
        return Err(uncertain());
    }
    // Read the historical segment at its original cwd. The new Talos Session
    // inherits the current unbound directory, not the archived checkout.
    let destination = binding.cwd.clone();
    select_fork_source(&mut binding, at_turn_id);
    let origin = (binding.session_id.clone(), at_turn_id.to_owned());
    if let Some(existing) = Binding::load(store, target).await? {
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
        .fork(&binding.session_id, &destination, cursor)
        .await?;
    if id.is_empty() || id == origin.0 {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "ACP fork did not return a new Session ID",
        ));
    }
    let mut child = Binding::new(destination, id);
    child.restore_mode = binding.restore_mode;
    child.forked_from = Some(origin);
    child.create(store, target).await
}

#[cfg(test)]
#[path = "native_tests.rs"]
mod tests;

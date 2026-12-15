//! Native work belongs to a Session, including when no Turn is reading its queue.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use agent_client_protocol::{
    schema::MaybeUndefined,
    v2::{schema, ConnectionTo},
    Agent,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentWorkItem, AgentWorkKind as Kind, TalosContentItem, TalosToolTaskStatus as Status,
};

const RECENT_ITEMS: usize = 64;
const TERMINAL_BYTES: usize = 64 * 1024;
const TOOL_BLOCKS: usize = 64;
const TOOL_BLOCK_BYTES: usize = 16 * 1024;

// A Session snapshot holds a preview, not a second copy of the native journal.
fn preview(content: &schema::ToolCallContent) -> schema::ToolCallContent {
    if let schema::ToolCallContent::Content(block) = content {
        if let Some(text) = crate::output::content_text(&block.content) {
            let offset = text.ceil_char_boundary(text.len().saturating_sub(TOOL_BLOCK_BYTES));
            return schema::ContentBlock::from(if offset == 0 {
                text.into_owned()
            } else {
                format!("…{}", &text[offset..])
            })
            .into();
        }
        return schema::ContentBlock::from("[Unsupported tool output]").into();
    }
    if serde_json::to_vec(content).is_ok_and(|data| data.len() <= TOOL_BLOCK_BYTES) {
        content.clone()
    } else {
        schema::ContentBlock::from("[Tool output exceeds preview limit]").into()
    }
}

#[derive(Default)]
pub(crate) struct Terminal {
    bytes: Vec<u8>,
    truncated: bool,
    command: Option<String>,
    exit: Option<schema::TerminalExitStatus>,
    cancel: bool,
    stop_requested: bool,
}

impl Terminal {
    pub(crate) fn update(&mut self, update: &schema::TerminalUpdate) -> AgentResult<()> {
        if !update.command.is_undefined() {
            self.command = update.command.value().cloned();
        }
        if !update.capabilities.is_undefined() {
            self.cancel = update
                .capabilities
                .value()
                .is_some_and(|c| c.cancel.is_some());
        }
        if !update.exit_status.is_undefined() {
            self.exit = update.exit_status.value().cloned();
        }
        if !update.output.is_undefined() {
            self.bytes.clear();
            self.truncated = false;
            if let Some(output) = update.output.value() {
                self.append(&output.data)?;
            }
        }
        Ok(())
    }

    pub(crate) fn append(&mut self, data: &str) -> AgentResult<()> {
        // Each chunk is independently encoded, and UTF-8 can span chunk boundaries.
        let bytes = STANDARD.decode(data).map_err(|_| {
            self.truncated = true;
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid ACP terminal output encoding",
            )
        })?;
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(TERMINAL_BYTES);
        if excess > 0 {
            self.bytes.drain(..excess.min(self.bytes.len()));
            self.truncated = true;
        }
        self.bytes
            .extend_from_slice(&bytes[bytes.len().saturating_sub(TERMINAL_BYTES)..]);
        Ok(())
    }

    fn status(&self) -> Status {
        match &self.exit {
            None => Status::Running,
            Some(_) if self.stop_requested => Status::Cancelled,
            Some(exit) if exit.signal.is_some() || exit.exit_code.is_some_and(|code| code != 0) => {
                Status::Failed
            }
            Some(_) => Status::Completed,
        }
    }

    pub(crate) fn content(&self) -> TalosContentItem {
        TalosContentItem::BashOutput {
            session_id: None,
            status: self.status(),
            exit_code: self
                .exit
                .as_ref()
                .and_then(|s| s.exit_code)
                .and_then(|code| code.try_into().ok()),
            stdout: String::from_utf8_lossy(&self.bytes).into_owned(),
            stderr: String::new(),
            truncated: self.truncated,
            elapsed_ms: None,
            output_log: None,
        }
    }
}

type Key = (Kind, String);

#[derive(Default)]
pub(crate) struct Work {
    session_id: Option<schema::SessionId>,
    // Keep recent ended items addressable for final output and late notifications.
    listed: BTreeMap<Key, bool>,
    recent: VecDeque<Key>,
    tools: BTreeMap<String, schema::ToolCallUpdate>,
    terminals: BTreeMap<String, Terminal>,
    children: BTreeMap<String, schema::SubagentUpdate>,
    last_terminal_stop: Option<tokio::time::Instant>,
    idle: bool,
    background_reported: bool,
}

impl Work {
    // Only the identity of previously live work survives a lost attachment.
    // The new snapshot must establish status, output and permissions afresh.
    pub(crate) fn attach(&mut self, id: &schema::SessionId) {
        let mut next = Self {
            session_id: Some(id.clone()),
            ..Self::default()
        };
        if self.session_id.as_ref() == Some(id) {
            next.listed = std::mem::take(&mut self.listed);
            next.listed.retain(|_, listed| *listed);
        }
        *self = next;
    }

    pub(crate) fn has_active(&self) -> bool {
        self.listed.values().any(|listed| *listed)
    }

    // A permission may arrive before the corresponding RequiresAction update.
    pub(crate) fn permission(&mut self) {
        self.idle = false;
    }

    /// True means the update belongs only to the Session, never a Turn.
    pub(crate) fn observe(&mut self, update: &schema::SessionUpdate) -> bool {
        use schema::SessionUpdate::*;
        let key = match update {
            StateUpdate(state) => {
                self.background_reported = state.background().is_some();
                if let Some(items) = state.background() {
                    self.replace(items);
                }
                let was_idle = self.idle;
                self.idle = matches!(state, schema::StateUpdate::Idle(_));
                if self.idle {
                    self.tools
                        .retain(|id, _| self.listed.contains_key(&(Kind::Tool, id.clone())));
                    self.terminals
                        .retain(|id, _| self.listed.contains_key(&(Kind::Terminal, id.clone())));
                    self.children
                        .retain(|id, _| self.listed.contains_key(&(Kind::Subagent, id.clone())));
                }
                return self.idle && was_idle;
            }
            ToolCallUpdate(tool) => {
                let id = tool.tool_call_id.to_string();
                let patch = schema::ToolCallUpdate::new(tool.tool_call_id.clone())
                    .name(tool.name.clone())
                    .title(tool.title.clone())
                    .status(tool.status.clone())
                    .capabilities(tool.capabilities.clone())
                    .content(match &tool.content {
                        MaybeUndefined::Undefined => MaybeUndefined::Undefined,
                        MaybeUndefined::Null => MaybeUndefined::Null,
                        MaybeUndefined::Value(blocks) => MaybeUndefined::Value(
                            blocks[blocks.len().saturating_sub(TOOL_BLOCKS)..]
                                .iter()
                                .map(preview)
                                .collect::<Vec<_>>(),
                        ),
                    });
                self.tools
                    .entry(id.clone())
                    .or_insert_with(|| schema::ToolCallUpdate::new(tool.tool_call_id.clone()))
                    .apply_update(patch);
                (Kind::Tool, id)
            }
            ToolCallContentChunk(chunk) => {
                let id = chunk.tool_call_id.to_string();
                let tool = self
                    .tools
                    .entry(id.clone())
                    .or_insert_with(|| schema::ToolCallUpdate::new(chunk.tool_call_id.clone()));
                match &mut tool.content {
                    MaybeUndefined::Value(contents) => {
                        if contents.len() == TOOL_BLOCKS {
                            contents.remove(0);
                        }
                        contents.push(preview(&chunk.content));
                    }
                    _ => tool.content = MaybeUndefined::Value(vec![preview(&chunk.content)]),
                }
                (Kind::Tool, id)
            }
            TerminalUpdate(update) => {
                let id = update.terminal_id.to_string();
                // Invalid bytes mark the preview truncated. Foreground output also
                // reports the typed decoding error to the Turn.
                let _ = self.terminals.entry(id.clone()).or_default().update(update);
                (Kind::Terminal, id)
            }
            TerminalOutputChunk(chunk) => {
                let id = chunk.terminal_id.to_string();
                let _ = self
                    .terminals
                    .entry(id.clone())
                    .or_default()
                    .append(&chunk.data);
                (Kind::Terminal, id)
            }
            SubagentUpdate(update) => {
                let child = self
                    .children
                    .entry(update.session_id.to_string())
                    .or_insert_with(|| schema::SubagentUpdate::new(update.session_id.clone()));
                if !update.title.is_undefined() {
                    child.title = update.title.clone();
                }
                if !update.capabilities.is_undefined() {
                    child.capabilities = update.capabilities.clone();
                }
                if !update.state.is_undefined() {
                    child.state = update.state.clone();
                }
                return true;
            }
            _ => return false,
        };
        self.idle || self.listed.contains_key(&key)
    }

    fn replace(&mut self, items: &[schema::BackgroundWork]) {
        use schema::BackgroundWork::*;
        let current = items
            .iter()
            .filter_map(|item| match item {
                ToolCall(tool) => Some((Kind::Tool, tool.tool_call_id.to_string())),
                Terminal(term) => Some((Kind::Terminal, term.terminal_id.to_string())),
                Subagent(child) => Some((Kind::Subagent, child.session_id.to_string())),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>();
        self.recent.retain(|key| !current.contains(key));
        for (key, listed) in &mut self.listed {
            if *listed && !current.contains(key) {
                *listed = false;
                self.recent.push_back(key.clone());
            }
        }
        self.listed
            .extend(current.into_iter().map(|key| (key, true)));
        while self.recent.len() > RECENT_ITEMS {
            let key = self.recent.pop_front().expect("nonempty recent work");
            self.listed.remove(&key);
            match key.0 {
                Kind::Tool => {
                    self.tools.remove(&key.1);
                }
                Kind::Terminal => {
                    self.terminals.remove(&key.1);
                }
                Kind::Subagent => {
                    self.children.remove(&key.1);
                }
            }
        }
    }

    fn cancellable(&self, kind: Kind, id: &str) -> bool {
        self.background_reported
            && self.listed.get(&(kind, id.to_owned())) == Some(&true)
            && match kind {
                Kind::Tool => self.tools.get(id).is_some_and(|tool| {
                    !finished(tool)
                        && tool
                            .capabilities
                            .value()
                            .is_some_and(|c| c.cancel.is_some())
                }),
                Kind::Terminal => self
                    .terminals
                    .get(id)
                    .is_some_and(|term| term.exit.is_none() && term.cancel && !term.stop_requested),
                Kind::Subagent => self.children.get(id).is_some_and(|child| {
                    !matches!(child.state.value(), Some(schema::StateUpdate::Idle(_)))
                        && child
                            .capabilities
                            .value()
                            .is_some_and(|c| c.cancel.is_some())
                }),
            }
    }

    pub(crate) fn items(&self) -> AgentResult<Vec<AgentWorkItem>> {
        if !self.background_reported {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Native background state is unknown",
            ));
        }
        let mut items = Vec::new();
        for ((kind, id), listed) in &self.listed {
            let mut item = AgentWorkItem {
                kind: *kind,
                id: id.clone(),
                title: None,
                status: None,
                cancellable: self.cancellable(*kind, id),
                output: Vec::new(),
            };
            match kind {
                Kind::Tool => {
                    if let Some(tool) = self.tools.get(id) {
                        item.title = tool.title.value().or_else(|| tool.name.value()).cloned();
                        if *listed || finished(tool) {
                            item.status = match tool.status.value() {
                                Some(schema::ToolCallStatus::Pending) => Some(Status::Queued),
                                Some(schema::ToolCallStatus::InProgress) => Some(Status::Running),
                                Some(schema::ToolCallStatus::Completed) => Some(Status::Completed),
                                Some(schema::ToolCallStatus::Cancelled) => Some(Status::Cancelled),
                                Some(schema::ToolCallStatus::Failed) => Some(Status::Failed),
                                _ => None,
                            };
                        }
                        if let Some(contents) = tool.content.value() {
                            item.output =
                                crate::output::tool_content(contents, &self.terminals, None)?;
                        }
                    }
                }
                Kind::Terminal => {
                    if let Some(term) = self.terminals.get(id) {
                        item.title = term.command.clone();
                        if *listed || term.exit.is_some() {
                            item.status = Some(term.status());
                        }
                        item.output.push(term.content());
                    }
                }
                Kind::Subagent => {
                    if let Some(child) = self.children.get(id) {
                        item.title = child.title.value().cloned();
                        item.status = match child.state.value() {
                            Some(schema::StateUpdate::Running(_)) if *listed => {
                                Some(Status::Running)
                            }
                            Some(schema::StateUpdate::Idle(idle))
                                if !listed
                                    || idle.background.as_ref().is_some_and(Vec::is_empty) =>
                            {
                                match idle.stop_reason {
                                    Some(schema::StopReason::Cancelled) => Some(Status::Cancelled),
                                    Some(schema::StopReason::Error(_)) => Some(Status::Failed),
                                    _ => Some(Status::Completed),
                                }
                            }
                            _ => None,
                        };
                    }
                }
            }
            items.push(item);
        }
        Ok(items)
    }
}

pub(crate) fn finished(tool: &schema::ToolCallUpdate) -> bool {
    matches!(
        tool.status.value(),
        Some(
            schema::ToolCallStatus::Completed
                | schema::ToolCallStatus::Failed
                | schema::ToolCallStatus::Cancelled
        )
    )
}

// Shell processes can outlive the adapter's process group. Stop them while
// their native IDs and capabilities are still valid. Session close remains
// authoritative if a command finishes concurrently or rejects cancellation.
pub(crate) async fn stop_terminals(
    work: &Mutex<Work>,
    connection: &ConnectionTo<Agent>,
    session: &schema::SessionId,
    grace: std::time::Duration,
) {
    let ids: Vec<_> = {
        let state = work.lock().unwrap();
        state
            .terminals
            .keys()
            .filter(|id| state.cancellable(Kind::Terminal, id))
            .cloned()
            .collect()
    };
    for id in ids {
        let _ = cancel(work, connection, session, Kind::Terminal, &id).await;
    }
    let last = work.lock().unwrap().last_terminal_stop;
    if let Some(stop) = last {
        tokio::time::sleep_until(stop + grace).await;
    }
}

pub(crate) async fn cancel(
    work: &Mutex<Work>,
    connection: &ConnectionTo<Agent>,
    session: &schema::SessionId,
    kind: Kind,
    id: &str,
) -> AgentResult<()> {
    // Queue the operation under the same lock as capability updates, then
    // release it before waiting for a response or any cleanup notifications.
    let authorized = || {
        let guard = work.lock().unwrap();
        if !guard.cancellable(kind, id) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP work does not currently permit cancellation",
            ));
        }
        Ok(guard)
    };
    match kind {
        Kind::Tool => {
            let request = {
                let _guard = authorized()?;
                connection.send_request(schema::CancelToolCallRequest::new(session.clone(), id))
            };
            request.block_task().await.map_err(crate::sdk_error)?;
        }
        Kind::Terminal => {
            let request = {
                let _guard = authorized()?;
                connection.send_request(schema::CancelTerminalRequest::new(session.clone(), id))
            };
            request.block_task().await.map_err(crate::sdk_error)?;
            let mut state = work.lock().unwrap();
            state.last_terminal_stop = Some(tokio::time::Instant::now());
            if let Some(term) = state.terminals.get_mut(id) {
                term.stop_requested = true;
            }
        }
        Kind::Subagent => {
            let _guard = authorized()?;
            if id == session.0.as_ref() {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "Cannot target the parent Session",
                ));
            }
            connection
                .send_notification(schema::CancelSessionNotification::new(id))
                .map_err(crate::sdk_error)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "work_tests.rs"]
mod tests;

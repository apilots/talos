//! Preserve ACP update order in the canonical Harness event stream.

mod compaction;

use std::collections::{BTreeMap, HashMap};

use crate::work::{finished, Terminal};
use agent_client_protocol::{schema::MaybeUndefined, v2::schema};
pub(crate) use compaction::{unix_timestamp_secs, Compactions, ContextWindowState};
use talos_agent::{
    AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult, SessionTurnResult,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentReasoning, AgentStopReason, AgentToolCall, AgentToolCallArguments, AgentToolResult,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    ContextCompactionTrigger, TalosContentItem, TalosToolFileDiff, TokenUsage, ToolArguments,
};

pub(crate) struct TurnOutput {
    events: Option<AgentEventSink>,
    messages: Vec<Message>,
    message_positions: HashMap<(bool, schema::MessageId), usize>,
    anonymous_role: Option<bool>,
    tools: BTreeMap<String, Tool>,
    last_tool_call: Option<String>,
    terminals: BTreeMap<String, Terminal>,
    files: crate::files::TurnFiles,
    context_window: ContextWindowState,
    available_commands: Option<Vec<schema::AvailableCommand>>,
    compactions: Compactions,
}

struct Message {
    handle: AgentMessageHandle,
    blocks: Vec<AgentMessageBlockHandle>,
    reasoning: bool,
}

struct Tool {
    handle: AgentMessageHandle,
    snapshot: schema::ToolCallUpdate,
    detached: bool,
    files: BTreeMap<usize, TalosContentItem>,
    blocks: Vec<AgentMessageBlockHandle>,
}

impl TurnOutput {
    pub(crate) fn tool_block_id(&self, call_id: &str) -> Option<String> {
        Some(
            self.tools
                .get(call_id)?
                .blocks
                .first()?
                .block_id()
                .to_owned(),
        )
    }

    #[cfg(test)]
    pub(crate) fn new(events: AgentEventSink) -> Self {
        Self::with_context_window(events, ContextWindowState::default())
    }

    pub(crate) fn with_context_window(
        events: AgentEventSink,
        context_window: ContextWindowState,
    ) -> Self {
        Self {
            events: Some(events),
            messages: Vec::new(),
            message_positions: HashMap::new(),
            anonymous_role: None,
            tools: BTreeMap::new(),
            last_tool_call: None,
            terminals: BTreeMap::new(),
            files: Default::default(),
            context_window,
            available_commands: None,
            compactions: Compactions::default(),
        }
    }

    pub(crate) fn context_window(&self) -> ContextWindowState {
        self.context_window.clone()
    }

    pub(crate) fn turn_error(&self, error: TalosError) -> TalosError {
        let (error, _) = sanitize_turn_sdk_error(error);
        if error.is_code(ErrorCode::Cancelled) {
            return error;
        }
        let last_tool_call = self
            .last_tool_call
            .as_deref()
            .and_then(|id| self.tools.get(id))
            .map(|tool| {
                let kind = tool
                    .snapshot
                    .kind
                    .value()
                    .filter(|kind| !matches!(kind, schema::ToolKind::Unknown(_)));
                let status = tool
                    .snapshot
                    .status
                    .value()
                    .filter(|status| !matches!(status, schema::ToolCallStatus::Other(_)));
                format!(
                    "message_id={} kind={kind:?} status={status:?}",
                    tool.handle.message_id()
                )
            })
            .unwrap_or_else(|| "none".to_owned());
        error.context(format!(
            "ACP turn failure: tool_call_count={} last_tool_call={last_tool_call}",
            self.tools.len()
        ))
    }

    pub(crate) fn take_available_commands(&mut self) -> Option<Vec<schema::AvailableCommand>> {
        self.available_commands.take()
    }

    /// Release the finished invocation's event stream while retaining resumable handles.
    pub(crate) fn suspend(&mut self) {
        self.anonymous_role = None;
        self.events.take();
    }

    fn events(&self) -> &AgentEventSink {
        self.events
            .as_ref()
            .expect("ACP output is bound to an executing Turn")
    }

    /// Reacquire transient event handles from Harness's durable waiting checkpoint.
    pub(crate) fn rebind(&mut self, events: AgentEventSink) -> AgentResult<()> {
        for message in &mut self.messages {
            message.handle = events.resume_message(message.handle.message_id())?;
            for block in &mut message.blocks {
                *block = events.resume_block(block.message_id(), block.block_id())?;
            }
        }
        for tool in self.tools.values_mut() {
            tool.handle = events.resume_message(tool.handle.message_id())?;
            for block in &mut tool.blocks {
                *block = events.resume_block(block.message_id(), block.block_id())?;
            }
        }
        self.compactions.rebind(&events)?;
        self.events = Some(events);
        Ok(())
    }

    pub(crate) async fn update(
        &mut self,
        source: Option<(&crate::ProviderInner, &talos_agent::AgentSessionContext)>,
        update: schema::SessionUpdate,
    ) -> AgentResult<Option<SessionTurnResult>> {
        use schema::SessionUpdate;
        if !matches!(
            update,
            SessionUpdate::AgentMessageChunk(_) | SessionUpdate::AgentThoughtChunk(_)
        ) {
            self.anonymous_role = None;
        }
        if let SessionUpdate::StateUpdate(state) = &update {
            for item in state.background().into_iter().flatten() {
                if let schema::BackgroundWork::ToolCall(bg) = item {
                    if let Some(tool) = self.tools.get_mut(bg.tool_call_id.0.as_ref()) {
                        // Subsequent updates now belong to the Session, even if
                        // this item finishes before foreground idle.
                        tool.detached = true;
                    }
                }
            }
        }
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.chunk(false, chunk).await?;
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.chunk(true, chunk).await?;
            }
            SessionUpdate::AgentMessage(message) => {
                self.snapshot(false, message.message_id, message.content)
                    .await?;
            }
            SessionUpdate::AgentThought(message) => {
                self.snapshot(true, message.message_id, message.content)
                    .await?;
            }
            SessionUpdate::ToolCallUpdate(update) => self.tool_update(update, None, source).await?,
            SessionUpdate::ToolCallContentChunk(chunk) => {
                self.tool_update(
                    schema::ToolCallUpdate::new(chunk.tool_call_id),
                    Some(chunk.content),
                    source,
                )
                .await?;
            }
            SessionUpdate::TerminalUpdate(update) => {
                let id = update.terminal_id.to_string();
                self.terminals
                    .entry(id.clone())
                    .or_default()
                    .update(&update)?;
                self.refresh_terminal(&id).await?;
            }
            SessionUpdate::TerminalOutputChunk(chunk) => {
                let id = chunk.terminal_id.to_string();
                self.terminals
                    .entry(id.clone())
                    .or_default()
                    .append(&chunk.data)?;
                self.refresh_terminal(&id).await?;
            }
            SessionUpdate::UsageUpdate(usage) => {
                self.context_window.apply(&usage);
            }
            SessionUpdate::AvailableCommandsUpdate(commands) => {
                self.available_commands = Some(commands.available_commands);
            }
            SessionUpdate::CompactionUpdate(update) => {
                let events = self.events().clone();
                self.compactions
                    .apply_update(&events, ContextCompactionTrigger::ThresholdExceeded, update)
                    .await?;
            }
            SessionUpdate::CompactionSummaryChunk(chunk) => {
                let events = self.events().clone();
                self.compactions
                    .apply_chunk(&events, ContextCompactionTrigger::ThresholdExceeded, chunk)
                    .await?;
            }
            SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)) => {
                let context = self.context_window.context_usage(unix_timestamp_secs());
                if idle.usage.is_some() || context.is_some() || !self.tools.is_empty() {
                    let mut metrics = talos_agent_api::AgentRunMetrics {
                        context,
                        ..Default::default()
                    };
                    if let Some(usage) = idle.usage {
                        metrics.usage = token_usage(&usage)?;
                    }
                    // Count each native call once, regardless of streamed updates.
                    for tool in self.tools.values() {
                        metrics.tool_calls += 1;
                        match tool.snapshot.status.value() {
                            Some(schema::ToolCallStatus::Completed) => metrics.tool_successes += 1,
                            Some(schema::ToolCallStatus::Failed) => metrics.tool_errors += 1,
                            _ => {}
                        }
                    }
                    self.events().update_metrics(metrics).await?;
                }
                // Session routes only an observed active-to-idle transition here.
                // ACP allows Agents to omit the reason even when foreground work ends.
                let reason = idle.stop_reason.unwrap_or(schema::StopReason::EndTurn);
                let stop_reason = match reason {
                    schema::StopReason::EndTurn | schema::StopReason::Refusal => {
                        AgentStopReason::EndTurn
                    }
                    schema::StopReason::MaxTokens | schema::StopReason::MaxTurnRequests => {
                        AgentStopReason::OutputLimit
                    }
                    schema::StopReason::Cancelled => {
                        return Err(TalosError::new(
                            ErrorCode::Cancelled,
                            "ACP Turn was cancelled",
                        ));
                    }
                    schema::StopReason::Error(reason) => {
                        let error = match reason.error {
                            Some(source) => {
                                let safe = schema::Error::from(source.code);
                                match source.code {
                                    schema::ErrorCode::AuthRequired => TalosError::from_source(
                                        ErrorCode::Unauthenticated,
                                        "ACP Agent authentication required",
                                        safe,
                                    ),
                                    schema::ErrorCode::RequestCancelled => TalosError::from_source(
                                        ErrorCode::Cancelled,
                                        "ACP Agent operation was cancelled",
                                        safe,
                                    ),
                                    _ => {
                                        TalosError::internal("ACP Agent reported execution failure")
                                            .with_source(safe)
                                    }
                                }
                            }
                            None => TalosError::internal("ACP Agent reported execution failure"),
                        };
                        return Err(error);
                    }
                    _ => {
                        return Err(TalosError::new(
                            ErrorCode::InvalidRequest,
                            "ACP Agent reported an unsupported stop reason",
                        ));
                    }
                };
                if self
                    .tools
                    .values()
                    .any(|tool| !tool.detached && !finished(&tool.snapshot))
                {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "ACP foreground ended with unfinished Tool work",
                    ));
                }
                return Ok(Some(SessionTurnResult::Completed { stop_reason }));
            }
            SessionUpdate::StateUpdate(schema::StateUpdate::Unknown(_)) => {
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "ACP Agent lost observation of foreground execution",
                ));
            }
            // User echoes already have canonical provenance from Harness admission.
            // Configuration, metadata and replay notifications are owned by the Session.
            _ => {}
        }
        Ok(None)
    }

    pub(crate) async fn finish(&mut self, status: AgentMessageStatus) -> AgentResult<()> {
        let block_status = match status {
            AgentMessageStatus::Completed => AgentMessageBlockStatus::Completed,
            AgentMessageStatus::Failed => AgentMessageBlockStatus::Failed,
            AgentMessageStatus::Cancelled => AgentMessageBlockStatus::Cancelled,
            AgentMessageStatus::InProgress => {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "ACP finish requires a terminal status",
                ));
            }
        };
        for message in &self.messages {
            for block in &message.blocks {
                if status == AgentMessageStatus::Completed && !message.reasoning {
                    self.events()
                        .append_block_delta(
                            block,
                            AgentMessageBlockDeltaContent::AssistantTextPhase(
                                AgentAssistantTextPhase::FinalAnswer,
                            ),
                        )
                        .await?;
                }
                self.events().complete_block(block, block_status).await?;
            }
            self.events()
                .complete_message(&message.handle, status)
                .await?;
        }
        for tool in self.tools.values() {
            let (message_status, block_status) = match tool.snapshot.status.value() {
                Some(schema::ToolCallStatus::Completed) => (
                    AgentMessageStatus::Completed,
                    AgentMessageBlockStatus::Completed,
                ),
                Some(schema::ToolCallStatus::Failed) => {
                    (AgentMessageStatus::Failed, AgentMessageBlockStatus::Failed)
                }
                Some(schema::ToolCallStatus::Cancelled) => (
                    AgentMessageStatus::Cancelled,
                    AgentMessageBlockStatus::Cancelled,
                ),
                _ => (status, block_status),
            };
            for block in &tool.blocks {
                self.events().complete_block(block, block_status).await?;
            }
            self.events()
                .complete_message(&tool.handle, message_status)
                .await?;
        }
        let events = self.events().clone();
        self.compactions
            .finish(&events, status, block_status)
            .await?;
        self.messages.clear();
        self.message_positions.clear();
        self.anonymous_role = None;
        self.tools.clear();
        self.last_tool_call = None;
        Ok(())
    }

    async fn message(
        &mut self,
        reasoning: bool,
        native_id: &schema::MessageId,
    ) -> AgentResult<&mut Message> {
        // Only adjacent anonymous V1 chunks of the same role share a message.
        let anonymous = native_id.0.is_empty();
        let key = (reasoning, native_id.clone());
        if anonymous && self.anonymous_role == Some(reasoning) {
            return Ok(self
                .messages
                .last_mut()
                .expect("previous anonymous message"));
        }
        self.anonymous_role = None;
        if let Some(&index) = self.message_positions.get(&key) {
            return Ok(&mut self.messages[index]);
        }
        let handle = self.events().start_message(AgentMessageRole::Agent).await?;
        if anonymous {
            self.anonymous_role = Some(reasoning);
        } else {
            self.message_positions.insert(key, self.messages.len());
        }
        self.messages.push(Message {
            handle,
            blocks: Vec::new(),
            reasoning,
        });
        Ok(self.messages.last_mut().expect("inserted ACP message"))
    }

    async fn chunk(&mut self, reasoning: bool, chunk: schema::ContentChunk) -> AgentResult<()> {
        let content = text_content(chunk.content, reasoning)?;
        let events = self.events().clone();
        let message = self.message(reasoning, &chunk.message_id).await?;
        if let Some(block) = message.blocks.last() {
            let text = match content {
                AgentMessageBlockContent::AssistantText(text) => text.text,
                AgentMessageBlockContent::Reasoning(text) => text.text,
                _ => unreachable!("text_content returns text"),
            };
            events
                .append_block_delta(block, AgentMessageBlockDeltaContent::Text(text))
                .await?;
        } else {
            message
                .blocks
                .push(events.start_block(&message.handle, content).await?);
        }
        Ok(())
    }

    async fn snapshot(
        &mut self,
        reasoning: bool,
        native_id: schema::MessageId,
        content: MaybeUndefined<Vec<schema::ContentBlock>>,
    ) -> AgentResult<()> {
        let content = match content {
            MaybeUndefined::Undefined => return Ok(()),
            MaybeUndefined::Null => Vec::new(),
            MaybeUndefined::Value(content) => content,
        };
        let content = content
            .into_iter()
            .map(|content| text_content(content, reasoning))
            .collect::<AgentResult<Vec<_>>>()?;
        let events = self.events().clone();
        let message = self.message(reasoning, &native_id).await?;
        message.blocks = events
            .replace_message_blocks(&message.handle, content)
            .await?;
        Ok(())
    }

    async fn refresh_terminal(&mut self, id: &str) -> AgentResult<()> {
        let linked: Vec<_> = self.tools.values().filter(|tool| {
            tool.snapshot.content.value().is_some_and(|contents| contents.iter().any(|item| {
                matches!(item, schema::ToolCallContent::Terminal(t) if t.terminal_id.0.as_ref() == id)
            }))
        }).map(|tool| tool.snapshot.tool_call_id.clone()).collect();
        for tool in linked {
            self.tool_update(schema::ToolCallUpdate::new(tool), None, None)
                .await?;
        }
        Ok(())
    }

    async fn tool_update(
        &mut self,
        update: schema::ToolCallUpdate,
        chunk: Option<schema::ToolCallContent>,
        source: Option<(&crate::ProviderInner, &talos_agent::AgentSessionContext)>,
    ) -> AgentResult<()> {
        let events = self.events().clone();
        let key = update.tool_call_id.to_string();
        if !self.tools.contains_key(&key) {
            let handle = events.start_message(AgentMessageRole::Agent).await?;
            self.tools.insert(
                key.clone(),
                Tool {
                    handle,
                    snapshot: schema::ToolCallUpdate::new(update.tool_call_id.clone()),
                    detached: false,
                    files: Default::default(),
                    blocks: Vec::new(),
                },
            );
            self.last_tool_call = Some(key.clone());
        }
        let tool = self.tools.get_mut(&key).expect("inserted ACP Tool");
        let replace = !update.content.is_undefined();
        tool.snapshot.apply_update(update);
        let offset = if replace {
            tool.files.clear();
            Some(0)
        } else if let Some(chunk) = chunk {
            let content = &mut tool.snapshot.content;
            if let MaybeUndefined::Value(items) = content {
                items.push(chunk);
                Some(items.len() - 1)
            } else {
                *content = MaybeUndefined::Value(vec![chunk]);
                Some(0)
            }
        } else {
            None
        };
        // Only newly supplied foreground output can create files. A permission
        // description or terminal refresh cannot reuse a replaced block's ID.
        if let (Some(offset), Some((provider, context)), MaybeUndefined::Value(contents)) =
            (offset, source, &mut tool.snapshot.content)
        {
            for (index, content) in contents.iter_mut().enumerate().skip(offset) {
                if let Some(file) = self.files.import(content, provider, context).await? {
                    tool.files.insert(index, file);
                }
            }
        }
        tool.publish(&events, &self.terminals, Vec::new()).await
    }

    // Read the final bytes once the foreground has succeeded, never during
    // approval, history replay, or a later background notification.
    pub(crate) async fn import_workspace_files(
        &mut self,
        provider: &crate::ProviderInner,
        context: &talos_agent::AgentSessionContext,
    ) -> AgentResult<()> {
        let events = self.events().clone();
        let mut seen = std::collections::BTreeSet::new();
        for tool in self.tools.values_mut() {
            if tool.detached
                || !matches!(
                    tool.snapshot.status.value(),
                    Some(schema::ToolCallStatus::Completed)
                )
            {
                continue;
            }
            let mut artifacts = Vec::new();
            for path in tool
                .added_paths()
                .filter(|path| seen.insert(path.to_path_buf()))
            {
                if let Some(item) = self.files.workspace_file(provider, context, path).await? {
                    artifacts.push(item);
                }
            }
            if !artifacts.is_empty() {
                tool.publish(&events, &self.terminals, artifacts).await?;
            }
        }
        Ok(())
    }
}

impl Tool {
    fn added_paths(&self) -> impl Iterator<Item = &std::path::Path> {
        self.snapshot
            .content
            .value()
            .into_iter()
            .flatten()
            .filter_map(|block| match block {
                schema::ToolCallContent::Diff(diff) => Some(&diff.changes),
                _ => None,
            })
            .flatten()
            .filter_map(|change| match &change.operation {
                schema::DiffChangeOperation::Add(file) => Some(file.path.0.as_path()),
                _ => None,
            })
    }

    async fn publish(
        &mut self,
        events: &AgentEventSink,
        terminals: &BTreeMap<String, Terminal>,
        artifacts: Vec<TalosContentItem>,
    ) -> AgentResult<()> {
        let snapshot = &self.snapshot;
        let key = snapshot.tool_call_id.to_string();
        let name = snapshot
            .name
            .value()
            .or_else(|| snapshot.title.value())
            .cloned()
            .unwrap_or_else(|| "ACP Tool".into());
        let mut content = vec![AgentMessageBlockContent::ToolCall(AgentToolCall {
            call_id: key.clone(),
            name: name.clone(),
            arguments: AgentToolCallArguments::Complete {
                value: ToolArguments::from(
                    snapshot
                        .raw_input
                        .value()
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({})),
                ),
            },
            progress: Vec::new(),
        })];
        if let Some(output) = snapshot.content.value() {
            let mut output = tool_content(output, terminals, Some(&self.files))?;
            output.extend(artifacts);
            content.push(AgentMessageBlockContent::ToolResult(AgentToolResult {
                metrics: None,
                call_id: key,
                tool_name: name,
                content: output,
                is_error: matches!(
                    snapshot.status.value(),
                    Some(schema::ToolCallStatus::Failed)
                ),
            }));
        }
        self.blocks = events.replace_message_blocks(&self.handle, content).await?;
        Ok(())
    }
}

// Only use the data supplied by the Agent. A resource link grants no read access.
pub(crate) fn content_text(content: &schema::ContentBlock) -> Option<std::borrow::Cow<'_, str>> {
    match content {
        schema::ContentBlock::Text(text) => Some(text.text.as_str().into()),
        schema::ContentBlock::ResourceLink(link) => {
            Some(format!("{} ({})", link.name, link.uri).into())
        }
        schema::ContentBlock::Resource(resource) => match &resource.resource {
            schema::EmbeddedResourceResource::TextResourceContents(text) => {
                Some(text.text.as_str().into())
            }
            _ => None,
        },
        _ => None,
    }
}

fn output_text(content: &schema::ContentBlock) -> AgentResult<String> {
    content_text(content)
        .map(|text| text.into_owned())
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::UnsupportedMediaType,
                "Unsupported ACP output content",
            )
        })
}

fn text_content(
    content: schema::ContentBlock,
    reasoning: bool,
) -> AgentResult<AgentMessageBlockContent> {
    let text = output_text(&content)?;
    Ok(if reasoning {
        AgentMessageBlockContent::Reasoning(AgentReasoning { text })
    } else {
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::Pending,
            text,
        })
    })
}

pub(crate) fn tool_content(
    contents: &[schema::ToolCallContent],
    terminals: &BTreeMap<String, Terminal>,
    files: Option<&BTreeMap<usize, TalosContentItem>>,
) -> AgentResult<Vec<TalosContentItem>> {
    use schema::{DiffChangeOperation as Op, ToolCallContent as Content};
    let mut result = Vec::new();
    for (index, content) in contents.iter().enumerate() {
        if let Some(file) = files.and_then(|items| items.get(&index)) {
            result.push(file.clone());
            continue;
        }
        match content {
            Content::Content(content) => result.push(TalosContentItem::Text {
                text: output_text(&content.content)?,
            }),
            Content::Terminal(term) => {
                if let Some(snapshot) = terminals.get(term.terminal_id.0.as_ref()) {
                    result.push(snapshot.content());
                } else {
                    result.push(TalosContentItem::Text {
                        text: format!("Terminal {}", term.terminal_id),
                    });
                }
            }
            Content::Session(child) => result.push(TalosContentItem::Text {
                text: format!("Session {}", child.session_id),
            }),
            Content::Diff(diff) => {
                let mut files = Vec::new();
                for change in &diff.changes {
                    let (path, old_path) = match &change.operation {
                        Op::Add(p) | Op::Delete(p) | Op::Modify(p) => (&p.path, None),
                        Op::Copy(p) | Op::Move(p) => {
                            (&p.path, Some(p.old_path.0.display().to_string()))
                        }
                        _ => {
                            return Err(TalosError::new(
                                ErrorCode::UnsupportedMediaType,
                                "Unsupported ACP diff operation",
                            ))
                        }
                    };
                    files.push(TalosToolFileDiff {
                        path: path.0.display().to_string(),
                        old_path,
                        hunks: Vec::new(),
                        truncated: false,
                    });
                }
                if !files.is_empty() {
                    result.push(TalosContentItem::Diff { files });
                }
                // ACP patches are optional and span files. Preserve the exact
                // patch separately without inventing per-file hunk boundaries.
                if let Some(patch) = &diff.patch {
                    result.push(TalosContentItem::Text {
                        text: patch.text.clone(),
                    });
                }
            }
            _ => {
                return Err(TalosError::new(
                    ErrorCode::UnsupportedMediaType,
                    "Unsupported ACP Tool output",
                ))
            }
        }
    }
    Ok(result)
}

pub(crate) fn token_usage(usage: &schema::Usage) -> AgentResult<TokenUsage> {
    let count = |n: u64| {
        u32::try_from(n).map_err(|_| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP token count exceeds the supported range",
            )
        })
    };
    Ok(TokenUsage {
        input_tokens: count(usage.input_tokens)?,
        output_tokens: count(usage.output_tokens)?,
        total_tokens: count(usage.total_tokens)?,
        reasoning_tokens: usage.thought_tokens.map(count).transpose()?,
        cache_creation_input_tokens: usage.cached_write_tokens.map(count).transpose()?,
        cache_read_input_tokens: usage.cached_read_tokens.map(count).transpose()?,
    })
}

// codex-acp reports ownership on session/resume only. Never infer it from provider text.
pub(crate) fn resume_error(
    kind: talos_types::AgentProviderKind,
    expected: &str,
    error: TalosError,
) -> TalosError {
    let writer = kind == talos_types::AgentProviderKind::Codex
        && !expected.is_empty()
        && std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<agent_client_protocol::Error>())
            .filter(|sdk| sdk.code == agent_client_protocol::ErrorCode::INVALID_REQUEST)
            .and_then(|sdk| sdk.data.as_ref())
            .is_some_and(|data| {
                data.get("reason").and_then(serde_json::Value::as_str)
                    == Some("thread_active_writer")
                    && data.get("threadId").and_then(serde_json::Value::as_str) == Some(expected)
            });
    if writer {
        TalosError::localized(talos_error::ErrorLocalization::CodexThreadActiveWriter)
    } else {
        error
    }
}

/// Redact raw ACP SDK errors during Turn setup before foreground output exists.
pub(crate) fn turn_setup_error(error: TalosError) -> TalosError {
    let (error, sdk_error) = sanitize_turn_sdk_error(error);
    let writer = error.is_code(ErrorCode::Conflict)
        && matches!(
            error.to_api_error().localization,
            Some(talos_error::ErrorLocalization::CodexThreadActiveWriter)
        );
    if (sdk_error || writer) && !error.is_code(ErrorCode::Cancelled) {
        error.context("ACP turn failure: tool_call_count=0 last_tool_call=none")
    } else {
        error
    }
}

fn sanitize_turn_sdk_error(error: TalosError) -> (TalosError, bool) {
    let Some(sdk_code) = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<agent_client_protocol::Error>())
        .map(|sdk| sdk.code)
    else {
        return (error, false);
    };
    let message = match error.error_code() {
        ErrorCode::Cancelled => "ACP Agent operation was cancelled",
        ErrorCode::Unauthenticated => "ACP Agent authentication required",
        _ => "ACP Agent operation failed",
    };
    let redacted = error
        .redact_message(message)
        .with_source(agent_client_protocol::Error::from(sdk_code));
    (redacted, true)
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;

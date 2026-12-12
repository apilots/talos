//! Preserve ACP update order in the canonical Harness event stream.

use std::collections::BTreeMap;

use agent_client_protocol::{schema::MaybeUndefined, v2::schema};
use talos_agent::{
    AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult, SessionTurnParams,
    SessionTurnResult,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentReasoning, AgentStopReason, AgentToolCall, AgentToolCallArguments, AgentToolResult,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::{TalosContentItem, ToolArguments};

pub(crate) struct TurnOutput {
    events: Option<AgentEventSink>,
    messages: BTreeMap<(bool, String), Message>,
    tools: BTreeMap<String, Tool>,
}

struct Message {
    handle: AgentMessageHandle,
    blocks: Vec<AgentMessageBlockHandle>,
    reasoning: bool,
}

struct Tool {
    handle: AgentMessageHandle,
    snapshot: schema::ToolCallUpdate,
    blocks: Vec<AgentMessageBlockHandle>,
}

impl TurnOutput {
    pub(crate) fn new(turn: &SessionTurnParams) -> Self {
        Self {
            events: Some(turn.events.clone()),
            messages: BTreeMap::new(),
            tools: BTreeMap::new(),
        }
    }

    /// Release the finished invocation's event stream while retaining resumable handles.
    pub(crate) fn suspend(&mut self) {
        self.events.take();
    }

    fn events(&self) -> &AgentEventSink {
        self.events
            .as_ref()
            .expect("ACP output is bound to an executing Turn")
    }

    /// Reacquire transient event handles from Harness's durable waiting checkpoint.
    pub(crate) async fn rebind(&mut self, turn: &SessionTurnParams) -> AgentResult<()> {
        self.rebind_events(turn.events.clone())
    }

    fn rebind_events(&mut self, events: AgentEventSink) -> AgentResult<()> {
        for message in self.messages.values_mut() {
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
        self.events = Some(events);
        Ok(())
    }

    pub(crate) async fn update(
        &mut self,
        update: schema::SessionUpdate,
    ) -> AgentResult<Option<SessionTurnResult>> {
        use schema::SessionUpdate;
        if let SessionUpdate::StateUpdate(state) = &update {
            if state.background().is_some_and(|work| !work.is_empty()) {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "ACP background work is not supported by this Provider",
                ));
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
            SessionUpdate::ToolCallUpdate(update) => self.tool_update(update).await?,
            SessionUpdate::ToolCallContentChunk(chunk) => {
                let tool = self.tools.get(&chunk.tool_call_id.to_string());
                let mut contents = tool
                    .and_then(|tool| tool.snapshot.content.value())
                    .cloned()
                    .unwrap_or_default();
                contents.push(chunk.content);
                self.tool_update(schema::ToolCallUpdate::new(chunk.tool_call_id).content(contents))
                    .await?;
            }
            SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)) => {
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
                        return Err(TalosError::new(
                            ErrorCode::InternalError,
                            reason.error.map_or_else(
                                || "ACP Agent reported execution failure".into(),
                                |error| error.to_string(),
                            ),
                        ));
                    }
                    _ => {
                        return Err(TalosError::new(
                            ErrorCode::InvalidRequest,
                            "ACP Agent reported an unsupported stop reason",
                        ));
                    }
                };
                if self.tools.values().any(|tool| {
                    !matches!(
                        tool.snapshot.status.value(),
                        Some(
                            schema::ToolCallStatus::Completed
                                | schema::ToolCallStatus::Failed
                                | schema::ToolCallStatus::Cancelled
                        )
                    )
                }) {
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
        for message in self.messages.values() {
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
        self.messages.clear();
        self.tools.clear();
        Ok(())
    }

    async fn message(
        &mut self,
        reasoning: bool,
        native_id: &schema::MessageId,
    ) -> AgentResult<&mut Message> {
        let key = (reasoning, native_id.to_string());
        if !self.messages.contains_key(&key) {
            let handle = self.events().start_message(AgentMessageRole::Agent).await?;
            self.messages.insert(
                key.clone(),
                Message {
                    handle,
                    blocks: Vec::new(),
                    reasoning,
                },
            );
        }
        Ok(self.messages.get_mut(&key).expect("inserted ACP message"))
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

    async fn tool_update(&mut self, update: schema::ToolCallUpdate) -> AgentResult<()> {
        let events = self.events().clone();
        let key = update.tool_call_id.to_string();
        if !self.tools.contains_key(&key) {
            let handle = events.start_message(AgentMessageRole::Agent).await?;
            self.tools.insert(
                key.clone(),
                Tool {
                    handle,
                    snapshot: schema::ToolCallUpdate::new(update.tool_call_id.clone()),
                    blocks: Vec::new(),
                },
            );
        }
        let tool = self.tools.get_mut(&key).expect("inserted ACP Tool");
        tool.snapshot.apply_update(update);
        let snapshot = &tool.snapshot;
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
            let output = output
                .iter()
                .map(tool_content)
                .collect::<AgentResult<Vec<_>>>()?;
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
        tool.blocks = events.replace_message_blocks(&tool.handle, content).await?;
        Ok(())
    }
}

fn text_content(
    content: schema::ContentBlock,
    reasoning: bool,
) -> AgentResult<AgentMessageBlockContent> {
    let schema::ContentBlock::Text(text) = content else {
        return Err(TalosError::new(
            ErrorCode::UnsupportedMediaType,
            "ACP rich message output is not supported by this Provider",
        ));
    };
    Ok(if reasoning {
        AgentMessageBlockContent::Reasoning(AgentReasoning { text: text.text })
    } else {
        AgentMessageBlockContent::AssistantText(AgentAssistantText {
            phase: AgentAssistantTextPhase::Pending,
            text: text.text,
        })
    })
}

fn tool_content(content: &schema::ToolCallContent) -> AgentResult<TalosContentItem> {
    match content {
        schema::ToolCallContent::Content(content) => match &content.content {
            schema::ContentBlock::Text(text) => Ok(TalosContentItem::Text {
                text: text.text.clone(),
            }),
            _ => Err(TalosError::new(
                ErrorCode::UnsupportedMediaType,
                "ACP rich Tool output is not supported by this Provider",
            )),
        },
        _ => Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP Tool output type is not supported by this Provider",
        )),
    }
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;

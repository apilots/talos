use std::collections::HashMap;
use std::time::Duration;

use agent_client_protocol::{v1, v2};
use talos_agent::{
    AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult, SessionTurnParams,
    SessionTurnResult,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessage, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentReasoning, AgentStopReason, AgentSystemNotice, SystemNoticeContent,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentUserContent, TalosTimelineNoticeLevel};

use crate::tools::{value, ToolUpdate, Tools};

use crate::protocol::{protocol_error, v1_stop, v2_stop, Peer, Update};

const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) fn prompt_text(message: &AgentMessage) -> AgentResult<Vec<String>> {
    message
        .blocks
        .iter()
        .map(|block| match &block.content {
            AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) => {
                Ok(text.clone())
            }
            _ => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "External Agent prompts support text input only",
            )),
        })
        .collect()
}

pub(crate) async fn execute(
    peer: &Peer,
    params: SessionTurnParams,
    contents: Vec<String>,
) -> (AgentResult<SessionTurnResult>, bool) {
    let cancellation = params.control.cancellation();
    let mut projection = Projection::new(params.events);
    let result = match peer.prompt(contents, &params.context.turn_id) {
        Ok(mut updates) => {
            let mut completion = Box::pin(pump(peer, &mut updates, &mut projection));
            tokio::select! {
                biased;
                _ = cancellation.requested() => {
                    match peer.cancel() {
                        Ok(()) => tokio::time::timeout(CANCEL_TIMEOUT, &mut completion)
                            .await
                            .unwrap_or_else(|_| Err(TalosError::new(ErrorCode::Timeout, "External Agent did not acknowledge cancellation"))),
                        Err(error) => Err(error),
                    }
                }
                result = &mut completion => result,
                _ = peer.ended() => Err(disconnected()),
            }
        }
        Err(error) => Err(error),
    };
    let status = if cancellation.is_requested()
        || matches!(&result, Ok(Err(error)) if error.is_code(ErrorCode::Cancelled))
    {
        AgentMessageStatus::Cancelled
    } else if matches!(&result, Ok(Ok(_))) {
        AgentMessageStatus::Completed
    } else {
        AgentMessageStatus::Failed
    };
    let reusable = result.is_ok();
    if let Err(error) = projection.finish(status).await {
        return (Err(error), false);
    }
    if cancellation.is_requested() {
        return (Err(crate::cancelled()), reusable);
    }
    (
        result
            .and_then(|stop| stop)
            .map(|stop_reason| SessionTurnResult::Completed { stop_reason }),
        reusable,
    )
}

// The outer Result is projection/transport failure. A delivered stop has a known protocol boundary.
async fn pump(
    peer: &Peer,
    updates: &mut tokio::sync::mpsc::Receiver<Update>,
    projection: &mut Projection,
) -> AgentResult<AgentResult<AgentStopReason>> {
    let mut active = false;
    let mut accepted = false;
    let mut idle = None;
    while let Some(update) = updates.recv().await {
        match update {
            Update::V1Done(response) => {
                return Ok(v1_stop(response.map_err(protocol_error)?.stop_reason))
            }
            Update::V2Accepted(response) => {
                response.map_err(protocol_error)?;
                accepted = true;
            }
            Update::V1(notification) if peer.is_v1_session(&notification.session_id) => {
                use v1::schema::{ContentBlock, SessionUpdate};
                match notification.update {
                    SessionUpdate::AgentMessageChunk(chunk) => {
                        if let ContentBlock::Text(text) = chunk.content {
                            projection.append(TextKind::Answer, "", text.text).await?;
                        }
                    }
                    SessionUpdate::AgentThoughtChunk(chunk) => {
                        if let ContentBlock::Text(text) = chunk.content {
                            projection.append(TextKind::Thought, "", text.text).await?;
                        }
                    }
                    SessionUpdate::ToolCall(call) => projection.tool(call.into()).await?,
                    SessionUpdate::ToolCallUpdate(update) => projection.tool(update.into()).await?,
                    SessionUpdate::Plan(plan) => {
                        projection
                            .plan(
                                plan.entries
                                    .into_iter()
                                    .map(|entry| (entry.status, entry.content)),
                            )
                            .await?;
                    }
                    _ => {}
                }
            }
            Update::V2(notification) if peer.is_v2_session(&notification.session_id) => {
                use v2::schema::{ContentBlock, SessionUpdate, StateUpdate};
                match notification.update {
                    SessionUpdate::StateUpdate(StateUpdate::Idle(state)) => {
                        if active {
                            idle = Some(state.stop_reason.ok_or_else(|| {
                                TalosError::new(
                                    ErrorCode::ProviderUnavailable,
                                    "External Agent ended a prompt without a stop reason",
                                )
                            })?);
                        }
                    }
                    SessionUpdate::StateUpdate(_) => active = true,
                    SessionUpdate::AgentMessageChunk(chunk) if active => {
                        if let ContentBlock::Text(text) = chunk.content {
                            projection
                                .append(TextKind::Answer, &chunk.message_id.0, text.text)
                                .await?;
                        }
                    }
                    SessionUpdate::AgentThoughtChunk(chunk) if active => {
                        if let ContentBlock::Text(text) = chunk.content {
                            projection
                                .append(TextKind::Thought, &chunk.message_id.0, text.text)
                                .await?;
                        }
                    }
                    SessionUpdate::AgentMessage(message) if active => {
                        use agent_client_protocol::schema::MaybeUndefined;
                        let text = match message.content {
                            MaybeUndefined::Value(blocks) => blocks
                                .into_iter()
                                .filter_map(|block| {
                                    if let ContentBlock::Text(text) = block {
                                        Some(text.text)
                                    } else {
                                        None
                                    }
                                })
                                .collect::<String>(),
                            MaybeUndefined::Null => String::new(),
                            MaybeUndefined::Undefined => continue,
                        };
                        projection.snapshot(&message.message_id.0, &text).await?;
                    }
                    SessionUpdate::ToolCallUpdate(update) if active => {
                        projection.tool(update.into()).await?
                    }
                    SessionUpdate::ToolCallContentChunk(chunk) if active => {
                        projection.tools.chunk(chunk)
                    }
                    SessionUpdate::PlanUpdate(update) if active => {
                        use v2::schema::PlanUpdateContent;
                        match update.plan {
                            PlanUpdateContent::Items(plan) => {
                                projection
                                    .plan(
                                        plan.entries
                                            .into_iter()
                                            .map(|entry| (entry.status, entry.content)),
                                    )
                                    .await?;
                            }
                            PlanUpdateContent::Markdown(plan) => {
                                projection.notice(plan.content).await?
                            }
                            _ => {}
                        }
                    }
                    SessionUpdate::SubagentUpdate(child) if active => {
                        match (value(child.title), value(child.state)) {
                            (title, Some(state)) => {
                                let label =
                                    title.unwrap_or_else(|| "External child agent".to_owned());
                                let status = match state {
                                    StateUpdate::Running(_) => "running",
                                    StateUpdate::Idle(_) => "idle",
                                    StateUpdate::RequiresAction(_) => "waiting for input",
                                    _ => "status unknown",
                                };
                                projection.notice(format!("{label} is {status}")).await?;
                            }
                            (Some(title), None) => {
                                projection
                                    .notice(format!("External child agent: {title}"))
                                    .await?
                            }
                            (None, None) => {}
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if let (true, Some(reason)) = (accepted, idle.as_ref()) {
            return Ok(v2_stop(reason.clone()));
        }
    }
    Err(disconnected())
}

fn disconnected() -> TalosError {
    TalosError::new(
        ErrorCode::ProviderUnavailable,
        "The external Agent disconnected before completing the prompt",
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TextKind {
    Answer,
    Thought,
}

struct TextBlock {
    handle: AgentMessageBlockHandle,
    text: String,
}

struct Projection {
    events: AgentEventSink,
    message: Option<AgentMessageHandle>,
    blocks: HashMap<(TextKind, String), TextBlock>,
    tools: Tools,
}

impl Projection {
    fn new(events: AgentEventSink) -> Self {
        Self {
            events,
            message: None,
            blocks: HashMap::new(),
            tools: Tools::default(),
        }
    }

    async fn append(&mut self, kind: TextKind, id: &str, text: String) -> AgentResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let message = self.message().await?;
        let key = (kind, id.to_owned());
        if let Some(block) = self.blocks.get_mut(&key) {
            block.text.push_str(&text);
            self.events
                .append_block_delta(&block.handle, AgentMessageBlockDeltaContent::Text(text))
                .await
        } else {
            let content = match kind {
                TextKind::Answer => AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: text.clone(),
                }),
                TextKind::Thought => {
                    AgentMessageBlockContent::Reasoning(AgentReasoning { text: text.clone() })
                }
            };
            let handle = self.events.start_block(&message, content).await?;
            self.blocks.insert(key, TextBlock { handle, text });
            Ok(())
        }
    }

    async fn snapshot(&mut self, id: &str, text: &str) -> AgentResult<()> {
        let prior = self
            .blocks
            .get(&(TextKind::Answer, id.to_owned()))
            .map_or("", |block| block.text.as_str());
        let suffix = text.strip_prefix(prior).ok_or_else(|| {
            TalosError::new(
                ErrorCode::ProviderUnavailable,
                "External Agent replaced text that was already streamed",
            )
        })?;
        self.append(TextKind::Answer, id, suffix.to_owned()).await
    }

    async fn message(&mut self) -> AgentResult<AgentMessageHandle> {
        if let Some(message) = &self.message {
            return Ok(message.clone());
        }
        let message = self.events.start_message(AgentMessageRole::Agent).await?;
        self.message = Some(message.clone());
        Ok(message)
    }

    async fn tool(&mut self, update: ToolUpdate) -> AgentResult<()> {
        let message = self.message().await?;
        self.tools.update(&self.events, &message, update).await
    }

    async fn plan(
        &self,
        entries: impl Iterator<Item = (impl std::fmt::Debug, String)>,
    ) -> AgentResult<()> {
        let text = entries
            .map(|(status, content)| format!("- [{status:?}] {content}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.notice(text).await
    }

    async fn notice(&self, text: String) -> AgentResult<()> {
        let message = self.events.start_message(AgentMessageRole::System).await?;
        let block = self
            .events
            .start_block(
                &message,
                AgentMessageBlockContent::SystemNotice(AgentSystemNotice {
                    level: TalosTimelineNoticeLevel::Info,
                    content: SystemNoticeContent::Text(text),
                }),
            )
            .await?;
        self.events
            .complete_block(&block, AgentMessageBlockStatus::Completed)
            .await?;
        self.events
            .complete_message(&message, AgentMessageStatus::Completed)
            .await
    }

    async fn finish(&mut self, status: AgentMessageStatus) -> AgentResult<()> {
        let Some(message) = &self.message else {
            return Ok(());
        };
        let block_status = match status {
            AgentMessageStatus::Completed => AgentMessageBlockStatus::Completed,
            AgentMessageStatus::Cancelled => AgentMessageBlockStatus::Cancelled,
            _ => AgentMessageBlockStatus::Failed,
        };
        self.tools
            .finish(
                &self.events,
                match block_status {
                    AgentMessageBlockStatus::Completed => AgentMessageBlockStatus::Cancelled,
                    status => status,
                },
            )
            .await?;
        for block in self.blocks.values() {
            self.events
                .complete_block(&block.handle, block_status)
                .await?;
        }
        self.events.complete_message(message, status).await
    }
}

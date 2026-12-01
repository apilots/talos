use std::time::Duration;

use agent_client_protocol::{v1, v2};
use talos_agent::{
    AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult, SessionTurnParams,
    SessionTurnResult,
};
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentReasoning, AgentStopReason, AgentSystemNotice, SystemNoticeContent,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::TalosTimelineNoticeLevel;

use crate::tools::{value, ToolUpdate, Tools};

use crate::protocol::{protocol_error, v1_stop, v2_stop, Peer, Update};

const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) async fn execute(
    peer: &Peer,
    mut params: SessionTurnParams,
    reader: Option<&dyn talos_agent::AttachmentReader>,
) -> (AgentResult<SessionTurnResult>, bool) {
    let cancellation = params.control.cancellation();
    let scope = talos_agent::TurnFileScope {
        owner_user_id: params.context.session.workspace.user_id.clone(),
        project_id: params.context.project_id.clone(),
    };
    if params.continuation.is_some() {
        return (
            Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP does not support Talos waiting-Turn continuation",
            )),
            true,
        );
    }
    if let Err(error) = peer.configure(&params.context.model_selection).await {
        return (Err(error), !peer.is_terminated());
    }
    let mut updates = match peer
        .prompt(&params.initial_input, &params.context, reader, &scope)
        .await
    {
        Ok(updates) => updates,
        Err(error) => {
            if let Err(cleanup) = peer.unsubscribe().await {
                return (Err(cleanup), false);
            }
            return (Err(error), !peer.is_terminated());
        }
    };
    let mut projection = Projection::new(params.events);
    let result = {
        let mut completion = Box::pin(pump(
            peer,
            &mut updates,
            &mut projection,
            &mut params.input,
            reader,
            &scope,
            &cancellation,
        ));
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
        }
    };
    if let Err(error) = peer.unsubscribe().await {
        return (Err(error), false);
    }
    let status = if cancellation.is_requested()
        || matches!(&result, Ok(Err(error)) if error.is_code(ErrorCode::Cancelled))
    {
        AgentMessageStatus::Cancelled
    } else if matches!(&result, Ok(Ok(_))) {
        AgentMessageStatus::Completed
    } else {
        AgentMessageStatus::Failed
    };
    let reusable = result.is_ok()
        || (peer.supports_background_state()
            && matches!(&result,Err(error) if error.is_code(ErrorCode::Timeout)));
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
    input: &mut talos_agent::SessionTurnInputReceiver,
    reader: Option<&dyn talos_agent::AttachmentReader>,
    scope: &talos_agent::TurnFileScope,
    cancellation: &talos_run_control::Cancellation,
) -> AgentResult<AgentResult<AgentStopReason>> {
    let (mut active, mut accepted) = (false, false);
    let mut idle = None;
    let mut input_open = true;
    loop {
        let update = tokio::select! {
            biased;
            _=cancellation.requested(), if input_open => {input.reject_pending(crate::cancelled());input_open=false;continue;},
            update = updates.recv() => match update { Some(update) => update, None => break },
            delivery = input.receive(), if input_open => {
                match delivery { Some(delivery) => peer.submit_input(delivery, reader, scope, cancellation).await?, None => input_open = false }
                continue;
            }
        };
        match update {
            Update::V1Tool(session_id, call) if peer.is_v1_session(&session_id) => {
                if let Some(update) = projection.tools.v1(*call, &peer.output).await? {
                    projection.tool(update).await?;
                }
            }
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
                    SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
                        ContentBlock::Text(text) => {
                            projection.append(TextKind::Answer, "", text.text).await?
                        }
                        content => {
                            projection
                                .rich(
                                    peer.output
                                        .v1(
                                            content,
                                            talos_agent_api::AgentAttachmentRole::Assistant,
                                        )
                                        .await?,
                                )
                                .await?
                        }
                    },
                    SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
                        ContentBlock::Text(text) => {
                            projection.append(TextKind::Thought, "", text.text).await?
                        }
                        content => {
                            projection
                                .rich(
                                    peer.output
                                        .v1(
                                            content,
                                            talos_agent_api::AgentAttachmentRole::Reasoning,
                                        )
                                        .await?,
                                )
                                .await?
                        }
                    },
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
                            idle =
                                Some(state.stop_reason.unwrap_or(v2::schema::StopReason::EndTurn));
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
                        projection
                            .snapshot(TextKind::Answer, &message.message_id.0, &text)
                            .await?;
                    }
                    SessionUpdate::AgentThought(message) if active => {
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
                        projection
                            .snapshot(TextKind::Thought, &message.message_id.0, &text)
                            .await?;
                    }
                    SessionUpdate::ToolCallUpdate(update) if active => {
                        if let Some(update) = projection.tools.buffer(update, &peer.output).await? {
                            projection.tool(update).await?;
                        }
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
    Err(peer.disconnected())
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
    events: Option<AgentEventSink>,
    message: Option<AgentMessageHandle>,
    blocks: Vec<((TextKind, String), TextBlock)>,
    tools: Tools,
}

impl Projection {
    fn events(&self) -> &AgentEventSink {
        self.events.as_ref().expect("active ACP projection")
    }

    fn new(events: AgentEventSink) -> Self {
        Self {
            events: Some(events),
            message: None,
            blocks: Vec::new(),
            tools: Tools::default(),
        }
    }

    async fn append(&mut self, kind: TextKind, id: &str, text: String) -> AgentResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let events = self.events().clone();
        let message = self.message().await?;
        let key = (kind, id.to_owned());
        if let Some((_, block)) = self
            .blocks
            .iter_mut()
            .find(|(candidate, _)| candidate == &key)
        {
            block.text.push_str(&text);
            events
                .append_block_delta(&block.handle, AgentMessageBlockDeltaContent::Text(text))
                .await
        } else {
            let content = match kind {
                TextKind::Answer => AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::Pending,
                    text: text.clone(),
                }),
                TextKind::Thought => {
                    AgentMessageBlockContent::Reasoning(AgentReasoning { text: text.clone() })
                }
            };
            let handle = self.events().start_block(&message, content).await?;
            self.blocks.push((key, TextBlock { handle, text }));
            Ok(())
        }
    }

    async fn snapshot(&mut self, kind: TextKind, id: &str, text: &str) -> AgentResult<()> {
        let key = (kind, id.to_owned());
        if let Some((_, block)) = self
            .blocks
            .iter_mut()
            .find(|(candidate, _)| candidate == &key)
        {
            block.text = text.to_owned();
            self.events
                .as_ref()
                .expect("active ACP projection")
                .append_block_delta(
                    &block.handle,
                    AgentMessageBlockDeltaContent::TextSnapshot(text.to_owned()),
                )
                .await
        } else {
            self.append(kind, id, text.to_owned()).await
        }
    }

    async fn message(&mut self) -> AgentResult<AgentMessageHandle> {
        if let Some(message) = &self.message {
            return Ok(message.clone());
        }
        let message = self.events().start_message(AgentMessageRole::Agent).await?;
        self.message = Some(message.clone());
        Ok(message)
    }

    async fn rich(&mut self, blocks: Vec<AgentMessageBlockContent>) -> AgentResult<()> {
        let message = self.message().await?;
        for content in blocks {
            let block = self.events().start_block(&message, content).await?;
            self.events()
                .complete_block(&block, AgentMessageBlockStatus::Completed)
                .await?;
        }
        Ok(())
    }

    async fn tool(&mut self, update: ToolUpdate) -> AgentResult<()> {
        let message = self.message().await?;
        self.tools
            .update(
                self.events.as_ref().expect("active ACP projection"),
                &message,
                update,
            )
            .await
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
        let message = self
            .events()
            .start_message(AgentMessageRole::System)
            .await?;
        let block = self
            .events()
            .start_block(
                &message,
                AgentMessageBlockContent::SystemNotice(AgentSystemNotice {
                    level: TalosTimelineNoticeLevel::Info,
                    content: SystemNoticeContent::Text(text),
                }),
            )
            .await?;
        self.events()
            .complete_block(&block, AgentMessageBlockStatus::Completed)
            .await?;
        self.events()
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
        for ((kind, _), block) in &self.blocks {
            if *kind == TextKind::Answer && status == AgentMessageStatus::Completed {
                self.events()
                    .append_block_delta(
                        &block.handle,
                        AgentMessageBlockDeltaContent::AssistantTextPhase(
                            AgentAssistantTextPhase::FinalAnswer,
                        ),
                    )
                    .await?;
            }
            self.events()
                .complete_block(&block.handle, block_status)
                .await?;
        }
        self.events().complete_message(message, status).await
    }
}

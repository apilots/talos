//! Scripted Provider for TurnService tests; Harness owns admission and settlement.
use super::*;
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentSession, SessionTurnParams, SessionTurnResult,
};

#[derive(Clone)]
pub(super) struct RecordingProvider {
    execution: Arc<RecordingAgentExecution>,
    capabilities: agent_protocol::AgentCapabilities,
}
impl RecordingProvider {
    pub(super) fn new(execution: Arc<RecordingAgentExecution>) -> Self {
        let rich_input = execution.rich_input.clone();
        Self {
            execution,
            capabilities: agent_protocol::AgentCapabilities {
                rich_input,
                dynamic_input: true,
                durable_continuation: true,
                user_actions: vec![
                    agent_protocol::AgentUserActionKind::Question,
                    agent_protocol::AgentUserActionKind::DynamicToolResult,
                    agent_protocol::AgentUserActionKind::SandboxApproval,
                ],
                context_compaction: false,
                native_sessions: false,
            },
        }
    }
}
impl AgentProvider for RecordingProvider {
    type Session = Self;
    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &self.capabilities
    }
    async fn session(&self, _: AgentSessionContext, _: AgentOperationControl) -> TalosResult<Self> {
        Ok(self.clone())
    }
    async fn shutdown(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}
impl AgentSession for RecordingProvider {
    async fn turn(&self, mut turn: SessionTurnParams) -> TalosResult<SessionTurnResult> {
        let request = AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            context: turn.context.clone(),
            input: turn.initial_input,
            intent: if turn.continuation.is_some() {
                agent_protocol::AgentRunIntent::RespondUserAction
            } else {
                agent_protocol::AgentRunIntent::Start
            },
        };
        if request.user_action_response().is_some() {
            self.execution
                .dynamic_turn_id
                .lock()
                .unwrap()
                .replace(request.context.turn_id.clone());
        }
        self.execution
            .stream_request
            .lock()
            .unwrap()
            .replace(request.clone());
        self.execution
            .stream_requests
            .lock()
            .unwrap()
            .push(request.clone());
        self.execution.stream_request_received.notify_one();
        if self.execution.hold_provider.load(Ordering::SeqCst) {
            self.execution.provider_reached.notify_one();
            self.execution.provider_release.notified().await;
        }
        let provider_error = self.execution.provider_error.lock().unwrap().take();
        if let Some(error) = provider_error {
            return Err(error);
        }
        if turn.continuation.is_some() {
            let journal = self.execution.worker_store.lock().unwrap().clone().unwrap();
            let checkpoint = journal.checkpoint(&turn.context.identity()).await?.unwrap();
            for message in checkpoint
                .messages
                .iter()
                .filter(|message| message.status == AgentMessageStatus::InProgress)
            {
                let handle = turn.events.resume_message(&message.message_id)?;
                for block in &message.blocks {
                    if matches!(
                        block.status,
                        AgentMessageBlockStatus::Running | AgentMessageBlockStatus::WaitingForInput
                    ) {
                        let block = turn
                            .events
                            .resume_block(&message.message_id, &block.block_id)?;
                        turn.events
                            .complete_block(&block, AgentMessageBlockStatus::Completed)
                            .await?;
                    }
                }
                turn.events
                    .complete_message(&handle, AgentMessageStatus::Completed)
                    .await?;
            }
            let message = turn.events.start_message(AgentMessageRole::Tool).await?;
            let block = turn
                .events
                .start_block(
                    &message,
                    AgentMessageBlockContent::ToolResult(AgentToolResult {
                        metrics: None,
                        call_id: "call-1".into(),
                        tool_name: "AskUser".into(),
                        content: vec![talos_types::talos::TalosContentItem::Text {
                            text: "resumed".into(),
                        }],
                        is_error: false,
                    }),
                )
                .await?;
            turn.events
                .complete_block(&block, AgentMessageBlockStatus::Completed)
                .await?;
            turn.events
                .complete_message(&message, AgentMessageStatus::Completed)
                .await?;
        }
        let should_error = {
            let mut remaining = self.execution.turn_errors_remaining.lock().unwrap();
            let fail = *remaining > 0;
            *remaining = remaining.saturating_sub(1);
            fail
        };
        if should_error {
            return Err(TalosError::internal("injected Turn failure"));
        }
        let stop_reason = self.execution.completed_stop_reason.lock().unwrap().take();
        if stop_reason == Some(StopReason::Cancelled) {
            return Err(TalosError::new(
                talos_error::ErrorCode::Cancelled,
                "injected cancellation",
            ));
        }
        let held = *self.execution.hold_running_turn.lock().unwrap();
        if held {
            let cancellation = turn.control.cancellation();
            loop {
                tokio::select! {
                    _ = self.execution.finish_turn.notified() => break,
                    _ = cancellation.requested() => return Err(TalosError::new(talos_error::ErrorCode::Cancelled, "Fixture execution cancelled.")),
                    delivery = turn.input.receive() => {
                        let Some(delivery) = delivery else { break; };
                        let params = AgentInputParams {
                            command: None,
                            agent_id: turn.context.session.agent_id.clone(),
                            identity: turn.context.identity(),
                            input: delivery.input().clone(),
                        };
                        self.execution.submitted_inputs.lock().unwrap().push(params);
                        self.execution.input_delivery_started.notify_one();
                        let hold = *self.execution.hold_input_delivery.lock().unwrap();
                        if hold { self.execution.input_delivery_release.notified().await; }
                        self.execution.input_delivery_completed.store(true, Ordering::SeqCst);
                        let error = self.execution.input_delivery_error.lock().unwrap().take();
                        match error { Some(error) => delivery.reject(error), None => delivery.accept() }
                    }
                }
            }
        }
        Ok(SessionTurnResult::Completed {
            stop_reason: AgentStopReason::EndTurn,
        })
    }
    async fn compact(
        &self,
        _: talos_agent::SessionCompactionParams,
    ) -> TalosResult<talos_agent::SessionCompactionResult> {
        unreachable!("Turn tests do not compact")
    }
    async fn clear(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
    async fn close(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

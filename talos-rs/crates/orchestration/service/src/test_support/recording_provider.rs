//! Scripted Provider for Turn tests. The real Harness owns admission and settlement.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentSession, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{
    AgentMessageBlockContent, AgentMessageRole, AgentStopReason, AgentToolResult,
};
use talos_error::TalosError;
use talos_types::talos::StopReason;
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct RecordingAgentExecution {
    pub(crate) extra_rich_input: Vec<agent_protocol::AgentUserContentKind>,
    // The execution runtime owns this provider. A strong link back would leak the fixture.
    pub(crate) runtime: Mutex<std::sync::Weak<crate::test_runtime::TestRuntimeHandle>>,
    pub(crate) execution_store: Mutex<Option<Arc<talos_store::SqliteExecutionStore>>>,
    pub(crate) stream_requests: Mutex<Vec<AgentRunParams>>,
    pub(crate) stream_request_received: Notify,
    pub(crate) input_delivery_error: Mutex<Option<talos_error::TalosError>>,
    pub(crate) provider_error: Mutex<Option<talos_error::TalosError>>,
    pub(crate) admission_fault: Arc<Mutex<crate::test_runtime::AdmissionFault>>,
    pub(crate) hold_input_delivery: Mutex<bool>,
    pub(crate) input_delivery_started: Notify,
    pub(crate) input_delivery_release: Notify,
    pub(crate) input_delivery_completed: Notify,
    pub(crate) submitted_inputs: Mutex<Vec<AgentInputParams>>,
    pub(crate) turn_errors_remaining: Mutex<usize>,
    pub(crate) completed_stop_reason: Mutex<Option<StopReason>>,
    pub(crate) hold_running_turn: Mutex<bool>,
    pub(crate) hold_provider: AtomicBool,
    pub(crate) provider_reached: Notify,
    pub(crate) provider_release: Notify,
    pub(crate) finish_turn: Notify,
}

async fn wait_for_records<T>(
    records: &Mutex<Vec<T>>,
    received: &Notify,
    count: usize,
    timeout: Duration,
) {
    tokio::time::timeout(timeout, async {
        while records.lock().unwrap().len() < count {
            received.notified().await;
        }
    })
    .await
    .expect("Provider must receive admitted work");
}

pub(crate) async fn wait_for_stream_requests(execution: &RecordingAgentExecution, count: usize) {
    wait_for_records(
        &execution.stream_requests,
        &execution.stream_request_received,
        count,
        Duration::from_secs(10),
    )
    .await;
}

pub(crate) struct RecordingAgentCoordinator;

#[async_trait]
impl AgentCoordinator for RecordingAgentCoordinator {
    async fn ensure_new_session_eligible(
        &self,
        _provider_kind: talos_types::AgentProviderKind,
        _bound_agent_id: Option<&str>,
        _user_id: &str,
        target_node_id: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(node_id) = target_node_id {
            if node_id.trim().is_empty() {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Node ID cannot be empty",
                ));
            }
            if node_id != talos_types::LOCAL_COMPUTER_ID {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer node was not found",
                ));
            }
        }
        Ok(())
    }
    async fn start(&self, _params: AgentRunParams) -> TalosResult<AgentRunExecution> {
        unreachable!("Harness owns execution")
    }
    async fn submit_input(&self, _params: AgentInputParams) -> TalosResult<AgentAdmission> {
        unreachable!("Harness owns input")
    }
    async fn interrupt(&self, _params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        unreachable!("Harness owns cancellation")
    }
    async fn compact_session(&self, _params: AgentContext) -> TalosResult<AgentRunExecution> {
        unreachable!("Harness owns compaction")
    }
    async fn clear_session(
        &self,
        _params: AgentSessionContext,
        _expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        unreachable!("Harness owns clearing")
    }
    async fn close_session(
        &self,
        _params: AgentSessionContext,
        _expected: talos_types::SessionHistoryCursor,
    ) -> TalosResult<()> {
        unreachable!("Harness owns closing")
    }
}

#[derive(Clone)]
pub(crate) struct RecordingProvider {
    execution: Arc<RecordingAgentExecution>,
    capabilities: agent_protocol::AgentCapabilities,
}
impl RecordingProvider {
    pub(crate) fn new(execution: Arc<RecordingAgentExecution>) -> Self {
        let mut rich_input = vec![agent_protocol::AgentUserContentKind::File];
        rich_input.extend_from_slice(&execution.extra_rich_input);
        Self {
            execution,
            capabilities: agent_protocol::AgentCapabilities {
                rich_input,
                dynamic_input: true,
                durable_continuation: true,
                user_actions: vec![
                    agent_protocol::AgentUserActionKind::Question,
                    agent_protocol::AgentUserActionKind::Form,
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
            session_input: None,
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
        self.execution.stream_requests.lock().unwrap().push(request);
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
            let journal = self
                .execution
                .execution_store
                .lock()
                .unwrap()
                .clone()
                .unwrap();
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
        if *self.execution.hold_running_turn.lock().unwrap() {
            let cancellation = turn.control.cancellation();
            loop {
                tokio::select! {
                    _ = self.execution.finish_turn.notified() => break,
                    _ = cancellation.requested() => {
                        return Err(TalosError::new(talos_error::ErrorCode::Cancelled, "Fixture execution cancelled."));
                    }
                    delivery = turn.input.receive() => {
                        let Some(delivery) = delivery else { break; };
                        let params = AgentInputParams {
                            session_input: None,
                            command: None,
                            provider_kind: turn.context.session.provider_kind,
                            bound_agent_id: turn.context.session.bound_agent_id.clone(),
                            identity: turn.context.identity(),
                            input: delivery.input().clone(),
                        };
                        self.execution.submitted_inputs.lock().unwrap().push(params);
                        self.execution.input_delivery_started.notify_one();
                        let hold = *self.execution.hold_input_delivery.lock().unwrap();
                        if hold { self.execution.input_delivery_release.notified().await; }
                        self.execution.input_delivery_completed.notify_one();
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
        unreachable!("Recording Provider does not compact")
    }
    async fn clear(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
    async fn close(&self, _: AgentOperationControl) -> TalosResult<()> {
        Ok(())
    }
}

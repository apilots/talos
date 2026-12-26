//! Scripted Provider for Turn tests. The real Harness owns admission and settlement.
use agent_protocol::{AgentInputParams, AgentRunParams, AgentSessionContext};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentSession, SessionTurnParams, SessionTurnResult,
};
use talos_agent_api::{
    AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentStopReason, AgentToolResult,
};
use talos_error::{TalosError, TalosResult};
use talos_types::talos::StopReason;
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct RecordingAgentExecution {
    pub(crate) native_sessions: bool,
    pub(crate) extra_rich_input: Vec<agent_protocol::AgentUserContentKind>,
    // The execution runtime owns this provider. A strong link back would leak the fixture.
    pub(crate) runtime: Mutex<std::sync::Weak<crate::test_support::runtime::TestRuntimeHandle>>,
    pub(crate) execution_store: Mutex<Option<Arc<talos_store::SqliteExecutionStore>>>,
    pub(crate) stream_requests: Mutex<Vec<AgentRunParams>>,
    pub(crate) stream_request_received: Notify,
    pub(crate) input_delivery_error: Mutex<Option<talos_error::TalosError>>,
    pub(crate) provider_error: Mutex<Option<talos_error::TalosError>>,
    pub(crate) admission_fault: Arc<Mutex<crate::test_support::runtime::AdmissionFault>>,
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
    pub(crate) hold_compaction: AtomicBool,
    pub(crate) compaction_reached: Notify,
    pub(crate) compaction_release: Notify,
    pub(crate) opened_sessions: Mutex<Vec<String>>,
    pub(crate) closed_sessions: Mutex<Vec<String>>,
    pub(crate) close_error: Mutex<Option<TalosError>>,
    pub(crate) hold_clear: AtomicBool,
    pub(crate) unconfirmed_clear: AtomicBool,
    pub(crate) clear_reached: Notify,
    pub(crate) clear_release: Notify,
    pub(crate) pending_waiting_input: Mutex<Option<talos_agent_api::AgentPendingInput>>,
    pub(crate) hold_cancel_waiting: AtomicBool,
    pub(crate) cancel_waiting_reached: Notify,
    pub(crate) cancel_waiting_release: Notify,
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

#[derive(Clone)]
pub(crate) struct RecordingProvider {
    session_id: Option<String>,
    execution: Arc<RecordingAgentExecution>,
    capabilities: agent_protocol::AgentCapabilities,
}
impl RecordingProvider {
    pub(crate) fn new(execution: Arc<RecordingAgentExecution>) -> Self {
        let native_sessions = execution.native_sessions;
        let mut rich_input = vec![agent_protocol::AgentUserContentKind::File];
        rich_input.extend_from_slice(&execution.extra_rich_input);
        Self {
            execution,
            session_id: None,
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
                context_compaction: true,
                native_sessions,
                dream_memory: false,
            },
        }
    }
}
impl AgentProvider for RecordingProvider {
    type Session = Self;
    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &self.capabilities
    }
    async fn session(
        &self,
        context: AgentSessionContext,
        _: AgentOperationControl,
    ) -> TalosResult<Self> {
        self.execution
            .opened_sessions
            .lock()
            .unwrap()
            .push(context.session_id.clone());
        Ok(Self {
            session_id: Some(context.session_id),
            ..self.clone()
        })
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
        if let Some(pending) = self.execution.pending_waiting_input.lock().unwrap().take() {
            return Ok(SessionTurnResult::WaitingForInput {
                pending: Box::new(pending),
                continuation: talos_agent_api::AgentContinuationRef {
                    opaque_id: "waiting-token".into(),
                },
            });
        }
        Ok(SessionTurnResult::Completed {
            stop_reason: AgentStopReason::EndTurn,
        })
    }
    async fn compact(
        &self,
        _: talos_agent::SessionCompactionParams,
    ) -> TalosResult<talos_agent::SessionCompactionResult> {
        if self.execution.hold_compaction.load(Ordering::SeqCst) {
            self.execution.compaction_reached.notify_one();
            self.execution.compaction_release.notified().await;
        }
        Ok(talos_agent::SessionCompactionResult {
            usage: Default::default(),
        })
    }
    async fn clear(&self, control: AgentOperationControl) -> TalosResult<()> {
        if self.execution.hold_clear.load(Ordering::SeqCst) {
            self.execution.clear_reached.notify_one();
            self.execution.clear_release.notified().await;
        }
        if self.execution.unconfirmed_clear.load(Ordering::SeqCst) {
            control
                .tasks()
                .spawn(|_| async { talos_run_control::RunTaskCompletion::CleanupUnconfirmed(()) })
                .expect("spawn unconfirmed clear task")
                .await
                .expect("finish unconfirmed clear task");
        }
        Ok(())
    }
    async fn close(&self, _: AgentOperationControl) -> TalosResult<()> {
        if let Some(error) = self.execution.close_error.lock().unwrap().take() {
            return Err(error);
        }
        self.execution
            .closed_sessions
            .lock()
            .unwrap()
            .push(self.session_id.clone().expect("close acquired handle"));
        Ok(())
    }
    fn has_live_continuation(
        &self,
        _: &talos_agent_api::AgentContinuationRef,
    ) -> TalosResult<bool> {
        Ok(self.execution.hold_cancel_waiting.load(Ordering::SeqCst))
    }
    async fn cancel_waiting(
        &self,
        _: talos_agent_api::AgentContinuationRef,
        _: AgentOperationControl,
    ) -> TalosResult<()> {
        if self.execution.hold_cancel_waiting.load(Ordering::SeqCst) {
            self.execution.cancel_waiting_reached.notify_one();
            self.execution.cancel_waiting_release.notified().await;
        }
        Ok(())
    }
}

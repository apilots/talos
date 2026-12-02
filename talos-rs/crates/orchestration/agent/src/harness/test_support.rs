use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use talos_agent_api::{
    AgentContinuationRef, AgentMessageBlockContent, AgentMessageRole, AgentPendingInput,
    AgentStopReason, AgentTurnRef,
};
use talos_config::{EffectiveWorkspace, ProviderModelConfig};
use talos_types::{ModelInfo, ModelRef, ModelSelection, TokenUsage, UserPermissionMode};
use tokio::sync::Notify;

use super::{AgentResult, TalosError};
use crate::{
    AgentCapabilities, AgentContext, AgentOperationControl, AgentProvider, AgentRunParams,
    AgentSession, AgentSessionContext, SessionCompactionParams, SessionCompactionResult,
    SessionTurnParams, SessionTurnResult,
};

#[derive(Debug, Clone, Copy)]
pub(super) enum FakeMode {
    Release,
    ProgressThenRelease,
    FloodProgress,
    BurstProgress,
    LargeHistory,
    Input,
    PendingInput,
    RejectInput,
    Waiting,
    OpenThenFail,
    FailAcquisition,
    UnconfirmedAcquisition,
}

#[derive(Default)]
pub(super) struct ActivityCalls {
    pub(super) cancellations: Vec<talos_agent_api::AgentActivityTarget>,
    pub(super) responses: Vec<(String, talos_types::UserActionResponse)>,
}

#[derive(Default)]
pub(super) struct NativePause {
    pub(super) entered: Notify,
    pub(super) release: Notify,
    pub(super) finished: Notify,
}

#[derive(Clone)]
pub(super) struct FakeProvider {
    mode: FakeMode,
    capabilities: AgentCapabilities,
    pub(super) started: Arc<AtomicBool>,
    pub(super) continuations: Arc<std::sync::Mutex<Vec<Option<AgentContinuationRef>>>>,
    started_notify: Arc<Notify>,
    pub(super) release: Arc<Notify>,
    pub(super) input_received: Arc<AtomicBool>,
    pub(super) clear_called: Arc<AtomicBool>,
    clear_fails: bool,
    block_session_acquisition: bool,
    session_requested: Arc<AtomicBool>,
    session_requested_notify: Arc<Notify>,
    session_release: Arc<Notify>,
    pub(super) close_called: Arc<AtomicBool>,
    close_fails: bool,
    pub(super) shutdown_called: Arc<AtomicBool>,
    pub(super) shutdown_count: Arc<AtomicUsize>,
    pub(super) activity_calls: Option<Arc<std::sync::Mutex<ActivityCalls>>>,
    native_result: Option<talos_agent_api::AgentNativeSessionResult>,
    native_error: Option<talos_error::ErrorCode>,
    pub(super) native_pause: Option<Arc<NativePause>>,
    pub(super) native_calls: Arc<std::sync::Mutex<Vec<agent_protocol::AgentNativeSessionParams>>>,
}

#[derive(Clone)]
pub(super) struct FakeSession {
    provider: FakeProvider,
}

impl FakeProvider {
    pub(super) fn new(mode: FakeMode) -> Self {
        Self {
            mode,
            capabilities: AgentCapabilities {
                rich_input: Vec::new(),
                dynamic_input: true,
                user_actions: if matches!(mode, FakeMode::Waiting) {
                    vec![
                        crate::AgentUserActionKind::Question,
                        crate::AgentUserActionKind::SandboxApproval,
                    ]
                } else {
                    Vec::new()
                },
                durable_continuation: true,
                context_compaction: true,
            },
            started: Arc::new(AtomicBool::new(false)),
            continuations: Default::default(),
            started_notify: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            input_received: Arc::new(AtomicBool::new(false)),
            clear_called: Arc::new(AtomicBool::new(false)),
            clear_fails: false,
            block_session_acquisition: false,
            session_requested: Arc::new(AtomicBool::new(false)),
            session_requested_notify: Arc::new(Notify::new()),
            session_release: Arc::new(Notify::new()),
            close_called: Arc::new(AtomicBool::new(false)),
            close_fails: false,
            shutdown_called: Arc::new(AtomicBool::new(false)),
            shutdown_count: Default::default(),
            activity_calls: None,
            native_result: None,
            native_error: None,
            native_pause: None,
            native_calls: Default::default(),
        }
    }

    pub(super) fn with_clear_failure(mut self) -> Self {
        self.clear_fails = true;
        self
    }

    pub(super) fn with_blocked_session_acquisition(mut self) -> Self {
        self.block_session_acquisition = true;
        self
    }

    pub(super) fn with_close_failure(mut self) -> Self {
        self.close_fails = true;
        self
    }

    pub(super) fn with_capabilities(mut self, capabilities: AgentCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub(super) fn with_native_management(
        mut self,
        result: talos_agent_api::AgentNativeSessionResult,
    ) -> Self {
        self.native_result = Some(result);
        self
    }

    pub(super) fn with_native_failure(mut self, code: talos_error::ErrorCode) -> Self {
        self.native_error = Some(code);
        self
    }

    pub(super) fn with_blocked_native_management(mut self) -> Self {
        self.native_pause = Some(Arc::default());
        self
    }

    pub(super) fn with_activity_recording(mut self) -> Self {
        self.activity_calls = Some(Arc::default());
        self
    }

    pub(super) async fn wait_started(&self) {
        while !self.started.load(Ordering::Acquire) {
            self.started_notify.notified().await;
        }
    }

    pub(super) async fn wait_session_requested(&self) {
        while !self.session_requested.load(Ordering::Acquire) {
            self.session_requested_notify.notified().await;
        }
    }
}

impl AgentProvider for FakeProvider {
    type Session = FakeSession;

    fn capabilities(&self) -> &AgentCapabilities {
        &self.capabilities
    }

    async fn session(
        &self,
        _context: AgentSessionContext,
        control: AgentOperationControl,
        _activity: crate::AgentSessionActivitySink,
    ) -> AgentResult<Self::Session> {
        self.session_requested.store(true, Ordering::Release);
        self.session_requested_notify.notify_waiters();
        if self.block_session_acquisition {
            self.session_release.notified().await;
        }
        if matches!(
            self.mode,
            FakeMode::FailAcquisition | FakeMode::UnconfirmedAcquisition
        ) {
            let mode = self.mode;
            control
                .tasks()
                .spawn(move |_| async move {
                    if matches!(mode, FakeMode::UnconfirmedAcquisition) {
                        talos_run_control::RunTaskCompletion::CleanupUnconfirmed(())
                    } else {
                        talos_run_control::RunTaskCompletion::Confirmed(())
                    }
                })
                .expect("register Session resource")
                .await
                .expect("finish Session resource");
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "fake Session acquisition failed",
            ));
        }
        Ok(FakeSession {
            provider: self.clone(),
        })
    }

    async fn shutdown(&self, _control: AgentOperationControl) -> AgentResult<()> {
        self.shutdown_called.store(true, Ordering::Release);
        self.shutdown_count.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

impl AgentSession for FakeSession {
    async fn manage_native(
        &self,
        params: agent_protocol::AgentNativeSessionParams,
        _control: AgentOperationControl,
    ) -> AgentResult<talos_agent_api::AgentNativeSessionResult> {
        if let Some(code) = self.provider.native_error {
            self.provider.native_calls.lock().unwrap().push(params);
            return Err(TalosError::new(code, "Fixture native lifecycle failure"));
        }
        let result = self.provider.native_result.clone().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Native Session management is not supported by this fixture.",
            )
        })?;
        self.provider.native_calls.lock().unwrap().push(params);
        if let Some(pause) = &self.provider.native_pause {
            pause.entered.notify_one();
            pause.release.notified().await;
            pause.finished.notify_one();
        }
        Ok(result)
    }

    async fn cancel_activity(
        &self,
        target: talos_agent_api::AgentActivityTarget,
    ) -> AgentResult<()> {
        let Some(calls) = &self.provider.activity_calls else {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Agent Provider does not support individual activity cancellation",
            ));
        };
        calls.lock().unwrap().cancellations.push(target);
        Ok(())
    }

    async fn respond_activity(
        &self,
        action_id: String,
        response: talos_types::UserActionResponse,
    ) -> AgentResult<()> {
        let Some(calls) = &self.provider.activity_calls else {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Agent Provider does not support Session activity interactions",
            ));
        };
        calls.lock().unwrap().responses.push((action_id, response));
        Ok(())
    }

    async fn turn(&self, mut turn: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        self.provider
            .continuations
            .lock()
            .unwrap()
            .push(turn.continuation.clone());
        self.provider.started.store(true, Ordering::Release);
        self.provider.started_notify.notify_waiters();
        match self.provider.mode {
            FakeMode::Release => {
                tokio::select! {
                    () = self.provider.release.notified() => completed(),
                    () = turn.control.cancellation().requested() => interrupted(),
                }
            }
            FakeMode::FloodProgress | FakeMode::BurstProgress => {
                for count in 1..=128 {
                    tokio::select! {
                        () = turn.control.cancellation().requested() => return interrupted(),
                        result = turn.events.update_metrics(talos_agent_api::AgentRunMetrics {
                            usage: TokenUsage { input_tokens: count, total_tokens: count, ..TokenUsage::default() },
                            ..talos_agent_api::AgentRunMetrics::default()
                        }) => result?,
                    }
                }
                match self.provider.mode {
                    FakeMode::FloodProgress => {
                        turn.control.cancellation().requested().await;
                        interrupted()
                    }
                    FakeMode::BurstProgress => completed(),
                    _ => unreachable!("progress mode"),
                }
            }
            FakeMode::LargeHistory => {
                for _ in 0..12 {
                    let message = turn.events.start_message(AgentMessageRole::Agent).await?;
                    let block = turn
                        .events
                        .start_block(
                            &message,
                            AgentMessageBlockContent::AssistantText(
                                talos_agent_api::AgentAssistantText {
                                    phase: talos_agent_api::AgentAssistantTextPhase::Commentary,
                                    text: "x".repeat(384 * 1024),
                                },
                            ),
                        )
                        .await?;
                    turn.events
                        .complete_block(&block, talos_agent_api::AgentMessageBlockStatus::Completed)
                        .await?;
                    turn.events
                        .complete_message(&message, talos_agent_api::AgentMessageStatus::Completed)
                        .await?;
                }
                completed()
            }
            FakeMode::ProgressThenRelease => {
                let message = turn.events.start_message(AgentMessageRole::Agent).await?;
                tokio::select! {
                    () = self.provider.release.notified() => {
                        turn.events.complete_message(&message, talos_agent_api::AgentMessageStatus::Completed).await?;
                        completed()
                    },
                    () = turn.control.cancellation().requested() => interrupted(),
                }
            }
            FakeMode::Input => {
                tokio::select! {
                    delivery = turn.input.receive() => {
                        let delivery = delivery.expect("Harness input channel remains open");
                        self.provider.input_received.store(true, Ordering::Release);
                        delivery.accept();
                        completed()
                    }
                    () = turn.control.cancellation().requested() => interrupted(),
                }
            }
            FakeMode::PendingInput => {
                let _delivery = turn
                    .input
                    .receive()
                    .await
                    .expect("Harness input channel remains open");
                self.provider.input_received.store(true, Ordering::Release);
                turn.control.cancellation().requested().await;
                interrupted()
            }
            FakeMode::RejectInput => {
                let delivery = turn
                    .input
                    .receive()
                    .await
                    .expect("Harness input channel remains open");
                delivery.reject(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "fake Provider rejected input",
                ));
                turn.control.cancellation().requested().await;
                interrupted()
            }
            FakeMode::Waiting => {
                turn.events
                    .update_metrics(talos_agent_api::AgentRunMetrics {
                        usage: TokenUsage {
                            input_tokens: 2,
                            output_tokens: 1,
                            total_tokens: 3,
                            ..TokenUsage::default()
                        },
                        ..talos_agent_api::AgentRunMetrics::default()
                    })
                    .await?;
                Ok(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: talos_types::PendingUserAction {
                            external_scope: None,
                            action_id: "action-1".into(),
                            call_id: "call-1".into(),
                            item_id: None,
                            state: talos_types::UserActionState::Pending,
                            params: talos_types::UserActionParams::Question(
                                talos_types::QuestionParams {
                                    header: "Continue".into(),
                                    question: "How should I continue?".into(),
                                    options: vec![],
                                },
                            ),
                        },
                    }),
                    continuation: AgentContinuationRef {
                        opaque_id: "continuation-1".to_string(),
                    },
                })
            }
            FakeMode::OpenThenFail => {
                let message = turn.events.start_message(AgentMessageRole::Agent).await?;
                let _block = turn
                    .events
                    .start_block(
                        &message,
                        AgentMessageBlockContent::AssistantText(
                            talos_agent_api::AgentAssistantText {
                                phase: talos_agent_api::AgentAssistantTextPhase::Commentary,
                                text: "partial".to_string(),
                            },
                        ),
                    )
                    .await?;
                Err(TalosError::from_source(
                    talos_error::ErrorCode::InternalError,
                    "fake Provider failed with open output",
                    std::io::Error::other("provider transport disconnected"),
                ))
            }
            FakeMode::FailAcquisition | FakeMode::UnconfirmedAcquisition => {
                unreachable!("failed acquisition cannot execute a Turn")
            }
        }
    }

    async fn compact(
        &self,
        _params: SessionCompactionParams,
    ) -> AgentResult<SessionCompactionResult> {
        Ok(SessionCompactionResult {
            usage: TokenUsage {
                input_tokens: 1,
                output_tokens: 2,
                total_tokens: 3,
                ..TokenUsage::default()
            },
        })
    }

    async fn clear(&self, _control: AgentOperationControl) -> AgentResult<()> {
        self.provider.clear_called.store(true, Ordering::Release);
        if self.provider.clear_fails {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "fake clear failed",
            ));
        }
        Ok(())
    }

    async fn close(&self, _control: AgentOperationControl) -> AgentResult<()> {
        self.provider.close_called.store(true, Ordering::Release);
        if self.provider.close_fails {
            return Err(TalosError::new(
                talos_error::ErrorCode::InternalError,
                "fake close failed",
            ));
        }
        Ok(())
    }
}

pub(super) fn run_params(identity: AgentTurnRef, message_id: &str) -> AgentRunParams {
    AgentRunParams {
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: context(identity.clone()),
        input: user_message(&identity, message_id),
        intent: agent_protocol::AgentRunIntent::Start,
    }
}

pub(super) const TEST_AGENT_ID: &str = "agent-1";

pub(super) fn user_message(
    identity: &AgentTurnRef,
    message_id: &str,
) -> talos_agent_api::AgentMessage {
    talos_agent_api::AgentMessage {
        message_id: message_id.to_string(),
        turn_id: identity.turn_id.clone(),
        role: talos_agent_api::AgentMessageRole::User,
        status: talos_agent_api::AgentMessageStatus::Completed,
        blocks: Vec::new(),
        created_at: 1,
        completed_at: Some(1),
    }
}

pub(super) fn context(identity: AgentTurnRef) -> AgentContext {
    AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: AgentSessionContext {
            agent_id: "agent-1".to_string(),
            session_id: identity.session_id,
            workspace: workspace(),
        },
        turn_id: identity.turn_id,
        project_id: None,
        working_directory: None,
        environment: None,
        model: ModelInfo::from_provider_model(
            "test".to_string(),
            ProviderModelConfig {
                reasoning_replay: Default::default(),
                reasoning_efforts: None,
                request_parameters: Default::default(),
                id: "model".to_string(),
                name: "Model".to_string(),
                context_window: 32_768,
                reasoning: false,
                reasoning_effort: Default::default(),
                speed: Default::default(),
                input: Vec::new(),
                cost: Default::default(),
            },
        ),
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".to_string(),
            id: "model".to_string(),
        }),
        permission_mode: UserPermissionMode::FullAccess,
    }
}

pub(super) fn session_params() -> AgentSessionContext {
    AgentSessionContext {
        agent_id: "agent-1".to_string(),
        session_id: "session-1".to_string(),
        workspace: workspace(),
    }
}

fn workspace() -> EffectiveWorkspace {
    EffectiveWorkspace {
        workspace_id: "workspace-1".to_string(),
        user_id: "user-1".to_string(),
        root: "/tmp/workspace-1".into(),
    }
}

fn completed() -> AgentResult<SessionTurnResult> {
    Ok(SessionTurnResult::Completed {
        stop_reason: AgentStopReason::EndTurn,
    })
}

fn interrupted() -> AgentResult<SessionTurnResult> {
    Err(TalosError::new(
        talos_error::ErrorCode::Cancelled,
        "fake Provider interrupted",
    ))
}

pub(super) async fn execution_store() -> (
    tempfile::TempDir,
    Arc<talos_store::execution::WorkerExecutionStore>,
) {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        talos_store::execution::WorkerExecutionStore::open(
            &directory.path().join("execution.sqlite"),
        )
        .await
        .unwrap(),
    );
    (directory, store)
}

pub(super) fn response_params(
    identity: AgentTurnRef,
    message_id: &str,
    action_id: &str,
) -> AgentRunParams {
    let mut params = run_params(identity, message_id);
    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params
        .input
        .blocks
        .push(talos_agent_api::AgentMessageBlock {
            block_id: format!("{message_id}-response"),
            status: talos_agent_api::AgentMessageBlockStatus::Completed,
            started_at: 1,
            completed_at: Some(1),
            content: AgentMessageBlockContent::UserContent(
                talos_agent_api::AgentUserContent::UserActionResponse {
                    action_id: action_id.into(),
                    response: talos_types::UserActionResponse::Question(
                        talos_types::QuestionAnswer::FreeForm {
                            text: "Continue".into(),
                        },
                    ),
                },
            ),
        });
    params
}

//! Deterministic Provider and Turn inputs shared by the Harness and transport tests.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use talos_agent_api::{
    AgentContinuationRef, AgentMessageBlockContent, AgentMessageRole, AgentPendingInput,
    AgentStopReason, AgentTurnRef,
};
use talos_config::EffectiveWorkspace;
use talos_types::{ModelRef, ModelSelection, TokenUsage, UserPermissionMode};
use tokio::sync::Notify;

use talos_agent::{
    AgentCapabilities, AgentContext, AgentOperationControl, AgentProvider, AgentResult,
    AgentSession, AgentSessionContext, AgentUserActionKind, SessionCompactionParams,
    SessionCompactionResult, SessionTurnParams, SessionTurnResult, AGENT_PROGRESS_EVENT_CAPACITY,
};
use talos_error::TalosError;

#[derive(Debug, Clone, Copy)]
pub enum FakeMode {
    Immediate,
    Release,
    ProgressThenRelease,
    FloodProgress,
    BurstProgress,
    BackpressuredProgress,
    LargeHistory,
    Input,
    PendingInput,
    RejectInput,
    Waiting,
    LiveWaiting,
    WaitingOnInterrupt,
    OpenThenFail,
    FailAcquisition,
    UnconfirmedAcquisition,
}

#[derive(Clone)]
pub struct FakeProvider {
    mode: FakeMode,
    capabilities: AgentCapabilities,
    pub started: Arc<AtomicBool>,
    pub(crate) continuations: Arc<std::sync::Mutex<Vec<Option<AgentContinuationRef>>>>,
    started_notify: Arc<Notify>,
    pub release: Arc<Notify>,
    pub input_received: Arc<AtomicBool>,
    pub(crate) waiting_cancelled: Arc<AtomicBool>,
    pub clear_called: Arc<AtomicBool>,
    clear_fails: bool,
    block_session_acquisition: bool,
    session_requested: Arc<AtomicBool>,
    session_requested_notify: Arc<Notify>,
    session_release: Arc<Notify>,
    pub close_called: Arc<AtomicBool>,
    close_fails: bool,
    pub shutdown_called: Arc<AtomicBool>,
    pub shutdown_count: Arc<AtomicUsize>,
    pub shutdown_fails: Arc<AtomicBool>,
    pub block_shutdown: Arc<AtomicBool>,
    pub shutdown_release: Arc<Notify>,
    waiting_session: Option<String>,
}

#[derive(Clone)]
pub struct FakeSession {
    provider: FakeProvider,
    session_id: String,
}

impl FakeProvider {
    pub fn new(mode: FakeMode) -> Self {
        Self {
            mode,
            capabilities: AgentCapabilities {
                rich_input: Vec::new(),
                dynamic_input: true,
                user_actions: if matches!(
                    mode,
                    FakeMode::Waiting | FakeMode::LiveWaiting | FakeMode::WaitingOnInterrupt
                ) {
                    vec![
                        AgentUserActionKind::Question,
                        AgentUserActionKind::SandboxApproval,
                    ]
                } else {
                    Vec::new()
                },
                durable_continuation: !matches!(mode, FakeMode::LiveWaiting),
                context_compaction: true,
                native_sessions: false,
                dream_memory: false,
            },
            started: Arc::new(AtomicBool::new(false)),
            continuations: Default::default(),
            started_notify: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            input_received: Arc::new(AtomicBool::new(false)),
            waiting_cancelled: Default::default(),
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
            shutdown_fails: Arc::new(AtomicBool::new(false)),
            block_shutdown: Arc::new(AtomicBool::new(false)),
            shutdown_release: Arc::new(Notify::new()),
            waiting_session: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_waiting_session(mut self, session_id: impl Into<String>) -> Self {
        self.waiting_session = Some(session_id.into());
        self.capabilities.user_actions = vec![
            AgentUserActionKind::Question,
            AgentUserActionKind::SandboxApproval,
        ];
        self
    }

    #[cfg(test)]
    pub(crate) fn with_clear_failure(mut self) -> Self {
        self.clear_fails = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_blocked_session_acquisition(mut self) -> Self {
        self.block_session_acquisition = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_close_failure(mut self) -> Self {
        self.close_fails = true;
        self
    }

    pub fn with_capabilities(mut self, capabilities: AgentCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub async fn wait_started(&self) {
        while !self.started.load(Ordering::Acquire) {
            self.started_notify.notified().await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn wait_session_requested(&self) {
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
        context: AgentSessionContext,
        control: AgentOperationControl,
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
            session_id: context.session_id,
        })
    }

    async fn shutdown(&self, _control: AgentOperationControl) -> AgentResult<()> {
        if self.block_shutdown.load(Ordering::Acquire) {
            self.shutdown_release.notified().await;
        }
        self.shutdown_called.store(true, Ordering::Release);
        self.shutdown_count.fetch_add(1, Ordering::AcqRel);
        if self.shutdown_fails.load(Ordering::Acquire) {
            return Err(TalosError::internal("fake shutdown failed"));
        }
        Ok(())
    }
}

impl AgentSession for FakeSession {
    async fn turn(&self, mut turn: SessionTurnParams) -> AgentResult<SessionTurnResult> {
        self.provider
            .continuations
            .lock()
            .unwrap()
            .push(turn.continuation.clone());
        self.provider.started.store(true, Ordering::Release);
        self.provider.started_notify.notify_waiters();
        let mode = if self.provider.waiting_session.as_deref() == Some(self.session_id.as_str()) {
            FakeMode::Waiting
        } else {
            self.provider.mode
        };
        match mode {
            FakeMode::Immediate => completed(),
            FakeMode::Release => {
                tokio::select! {
                    () = self.provider.release.notified() => completed(),
                    () = turn.control.cancellation().requested() => interrupted(),
                }
            }
            FakeMode::FloodProgress | FakeMode::BurstProgress | FakeMode::BackpressuredProgress => {
                let count = if matches!(self.provider.mode, FakeMode::BackpressuredProgress) {
                    turn.events.start_message(AgentMessageRole::Agent).await?;
                    AGENT_PROGRESS_EVENT_CAPACITY as u32 + 1
                } else {
                    128
                };
                for count in 1..=count {
                    tokio::select! {
                        () = turn.control.cancellation().requested() => return interrupted(),
                        result = turn.events.update_metrics(talos_agent_api::AgentRunMetrics {
                            usage: TokenUsage { input_tokens: count, total_tokens: count, ..TokenUsage::default() },
                            ..talos_agent_api::AgentRunMetrics::default()
                        }) => result?,
                    }
                }
                match self.provider.mode {
                    FakeMode::FloodProgress | FakeMode::BackpressuredProgress => {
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
            FakeMode::Waiting | FakeMode::LiveWaiting | FakeMode::WaitingOnInterrupt => {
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
                if matches!(self.provider.mode, FakeMode::WaitingOnInterrupt) {
                    turn.control.cancellation().requested().await;
                }
                Ok(SessionTurnResult::WaitingForInput {
                    pending: Box::new(AgentPendingInput::UserAction {
                        action: talos_types::PendingUserAction {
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

    fn has_live_continuation(&self, continuation: &AgentContinuationRef) -> AgentResult<bool> {
        Ok(matches!(self.provider.mode, FakeMode::LiveWaiting)
            && continuation.opaque_id == "continuation-1"
            && !self.provider.waiting_cancelled.load(Ordering::Acquire))
    }

    async fn cancel_waiting(
        &self,
        continuation: AgentContinuationRef,
        control: AgentOperationControl,
    ) -> AgentResult<()> {
        assert_eq!(continuation.opaque_id, "continuation-1");
        assert!(!control.cancellation().is_requested());
        self.provider
            .waiting_cancelled
            .store(true, Ordering::Release);
        Ok(())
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

pub const TEST_AGENT_ID: &str = "agent-1";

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

pub fn context(identity: AgentTurnRef) -> AgentContext {
    AgentContext {
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        history_cursor: None,
        session: AgentSessionContext {
            definition: None,
            provider_kind: talos_types::AgentProviderKind::Kernel,
            bound_agent_id: Some("agent-1".into()),
            session_id: identity.session_id,
            workspace: workspace(),
        },
        turn_id: identity.turn_id,
        project_id: None,
        working_directory: None,
        environment: None,
        model: None,
        model_selection: ModelSelection::without_reasoning(ModelRef {
            provider: "test".to_string(),
            id: "model".to_string(),
        }),
        permission_mode: Some(UserPermissionMode::FullAccess),
    }
}

pub fn session_params() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some("agent-1".into()),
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

pub async fn open_journal(home: &std::path::Path) -> Arc<talos_store::SqliteExecutionStore> {
    Arc::new(
        talos_store::SqliteExecutionStore::open(&home.join("execution.sqlite"))
            .await
            .unwrap(),
    )
}

/// Test-only harness wrapper exposing internal `DefaultAgentHarness::close_session` without
/// making `DefaultAgentHarness` or `create_default_agent_harness` public.
#[derive(Clone)]
pub struct TestProviderHarness {
    harness: Arc<dyn agent_protocol::AgentHarness>,
    close: Arc<
        dyn Fn(AgentSessionContext) -> talos_agent::AgentFuture<'static, AgentResult<()>>
            + Send
            + Sync,
    >,
}

impl TestProviderHarness {
    pub fn as_harness(&self) -> &dyn agent_protocol::AgentHarness {
        self.harness.as_ref()
    }

    pub fn into_arc(self) -> Arc<dyn agent_protocol::AgentHarness> {
        self.harness
    }

    pub async fn close_session(&self, params: AgentSessionContext) -> AgentResult<()> {
        (self.close)(params).await
    }
}

impl std::ops::Deref for TestProviderHarness {
    type Target = dyn agent_protocol::AgentHarness;

    fn deref(&self) -> &Self::Target {
        self.harness.as_ref()
    }
}

impl AsRef<dyn agent_protocol::AgentHarness + 'static> for TestProviderHarness {
    fn as_ref(&self) -> &(dyn agent_protocol::AgentHarness + 'static) {
        self.harness.as_ref()
    }
}

pub fn bind_closable_harness_for_test<P: AgentProvider>(
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    provider: P,
    journal: Arc<talos_store::SqliteExecutionStore>,
) -> TestProviderHarness {
    let concrete = crate::turns::invocation::create_default_agent_harness(
        provider_kind,
        bound_agent_id,
        provider,
        journal,
        Default::default(),
    );
    let closer = concrete.clone();
    TestProviderHarness {
        harness: concrete,
        close: Arc::new(move |params| {
            let closer = closer.clone();
            Box::pin(async move { closer.close_session(params).await })
        }),
    }
}

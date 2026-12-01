use super::*;

/// Adds test-only convenience operations without expanding the production TUI API.
pub(crate) trait TestTuiAppExt {
    fn send_user_message(
        &mut self,
        user_message: String,
    ) -> impl std::future::Future<Output = TalosResult<bool>> + Send;
}

impl TestTuiAppExt for TuiApp {
    async fn send_user_message(&mut self, user_message: String) -> TalosResult<bool> {
        self.send_user_message_with_skills(user_message, Vec::new(), Vec::new())
            .await
    }
}

pub(crate) struct MockGatewayState {
    pub(crate) activity: Option<talos_sdk::AgentSessionActivityEvent>,
    pub(crate) activity_read_failures_remaining: usize,
    pub(crate) activity_cancellations: Vec<talos_sdk::CancelSessionActivityRequest>,
    pub(crate) activity_cancel_failures_remaining: usize,
    pub(crate) activity_responses: Vec<talos_sdk::RespondSessionActivityRequest>,
    pub(crate) automation: Option<talos_sdk::SessionAutomationSnapshot>,
    pub(crate) automation_reads: usize,
    pub(crate) automation_requests: Vec<talos_sdk::AutomationRequest>,
    pub(crate) builtin_jobs: Vec<talos_sdk::BuiltinJobInfo>,
    pub(crate) models: Vec<ModelInfo>,
    pub(crate) default_model: talos_sdk::ModelRef,
    pub(crate) session_id: String,
    pub(crate) current_model: String,
    pub(crate) current_reasoning_effort: Option<talos_sdk::ReasoningEffort>,
    pub(crate) current_permission_mode: UserPermissionMode,
    pub(crate) submitted_turn_inputs: Vec<SubmitTurnInputRequest>,
    pub(crate) current_project_root: Option<PathBuf>,
    pub(crate) auth_email: Option<String>,
    pub(crate) updated_model: Option<String>,
    pub(crate) stream_counter: u64,
    pub(crate) list_models_failures_remaining: u8,
    pub(crate) connect_delay_ms: u64,
    pub(crate) stream_failures_remaining: u8,
    pub(crate) close_session_delay_ms: u64,
    pub(crate) close_session_failures_remaining: u8,
    pub(crate) shutdown_calls: usize,
    pub(crate) cancelled_sessions: Vec<String>,
    pub(crate) last_cancelled_turn_id: Option<String>,
    pub(crate) active_turn_id: Option<String>,
    pub(crate) active_input_origin: Option<talos_sdk::AutomationInputOrigin>,
    pub(crate) session_usage: talos_types::talos::TokenUsage,
    pub(crate) session_context_usage: Option<talos_sdk::ContextUsage>,
    pub(crate) compact_calls: usize,
    pub(crate) compact_failures_remaining: u8,
    pub(crate) clear_calls: usize,
    pub(crate) reconnect_calls: usize,
    pub(crate) reconnect_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    pub(crate) reconnect_since_event_ids: Vec<Option<String>>,
    pub(crate) reconnect_events: Vec<TimelineEvent>,
    pub(crate) session_subscription_calls: usize,
    pub(crate) session_subscription_since_event_ids: Vec<Option<String>>,
    pub(crate) session_subscription_events: Vec<TimelineEvent>,
    pub(crate) timeline_high_water_mark_event_id: Option<String>,
    pub(crate) sent_requests: Vec<StartTurnRequest>,
    pub(crate) upload_requests: Vec<(FileUploadRequest, Bytes)>,
    pub(crate) upload_failure_calls: Vec<usize>,
    pub(crate) start_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    pub(crate) upload_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    pub(crate) message_queue: MessageQueue,
    pub(crate) session_history_turns: Vec<SessionHistoryTurn>,
    pub(crate) next_queued_message_id: u64,
    pub(crate) message_queue_subscribers: Vec<mpsc::Sender<crate::client::SessionEvent>>,
}

pub(crate) struct MockGatewayClient {
    pub(crate) state: Arc<Mutex<MockGatewayState>>,
}

pub(crate) fn mock_model_info(id: &str, context_window: u32) -> ModelInfo {
    ModelInfo::from_provider_model(
        "mock",
        talos_types::ProviderModelConfig {
            reasoning_replay: Default::default(),
            reasoning_efforts: None,
            request_parameters: Default::default(),
            id: id.to_string(),
            name: id.to_string(),
            context_window,
            reasoning: false,
            reasoning_effort: Default::default(),
            speed: Default::default(),
            input: vec![talos_types::ModelInputKind::Text],
            cost: talos_types::ModelCostConfig::default(),
        },
    )
}

impl MockGatewayState {
    pub(super) fn session_info(&self, message_count: u64) -> SessionInfo {
        SessionInfo {
            session_kind: talos_types::SessionKind::Standard,
            node_id: "embedded".into(),
            id: self.session_id.clone(),
            title: "Untitled Session".to_string(),
            user_id: "test-user".to_string(),
            source_type: talos_types::talos::SessionSourceType::Http,
            source_provider: talos_types::talos::SessionSourceProvider::Sdk,
            model_selection: talos_sdk::ModelSelection {
                model_ref: talos_sdk::ModelRef {
                    provider: "mock".to_string(),
                    id: self.current_model.clone(),
                },
                reasoning_effort: self.current_reasoning_effort,
            },
            configured_default_mode: UserPermissionMode::FullAccess,
            effective_mode: self.current_permission_mode,
            created_at: 1,
            last_activity: 2,
            message_count,
            usage: talos_sdk::SessionUsage {
                tokens: self.session_usage.clone(),
                context: self.session_context_usage.clone(),
            },
            project_id: None,
            current_directory: self.current_project_root.clone(),
            pinned: false,
        }
    }

    pub(super) fn publish_message_queue_changed(&mut self) {
        let change = MessageQueueChangedNotification {
            session_id: self.session_id.clone(),
            revision: self.message_queue.revision,
        };
        self.message_queue_subscribers.retain(|sender| {
            sender
                .try_send(crate::client::SessionEvent::QueueChanged(change.clone()))
                .is_ok()
        });
    }
}

pub(crate) fn create_embedded_app() -> TuiApp {
    let client: Arc<dyn GatewayClient> = Arc::new(MockGatewayClient::new());
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn create_app_server_app() -> TuiApp {
    let client: Arc<dyn GatewayClient> = Arc::new(MockGatewayClient::new());
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn create_app_server_app_with_connect_delay(delay_ms: u64) -> TuiApp {
    let client: Arc<dyn GatewayClient> = Arc::new(MockGatewayClient::with_connect_delay(delay_ms));
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn create_app_server_app_with_model_list_failures(failures: u8) -> TuiApp {
    let client: Arc<dyn GatewayClient> =
        Arc::new(MockGatewayClient::with_list_models_failures(failures));
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn create_app_server_app_with_stream_failures(failures: u8) -> TuiApp {
    let client: Arc<dyn GatewayClient> =
        Arc::new(MockGatewayClient::with_stream_failures(failures));
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn create_app_server_app_with_close_delay(delay_ms: u64) -> TuiApp {
    let client: Arc<dyn GatewayClient> = Arc::new(MockGatewayClient::with_close_delay(delay_ms));
    TuiApp::new_with_gateway_client(client)
}

pub(crate) fn set_test_model_info(app: &mut TuiApp, model_id: &str, context_window: u32) {
    app.available_model_info = vec![mock_model_info(model_id, context_window)];
    app.available_models = vec![format!("mock:{model_id}")];
    app.current_model_provider = "mock".to_string();
}

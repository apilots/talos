use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use talos_sdk::{
    ContextCompactionStage, MessageQueue, ModelInfo, ModelRef, ModelSelection, ReasoningEffort,
    SessionInfo,
};
use talos_types::talos::TokenUsage;

use crate::client::GatewayClient;
use crate::model_picker::ReasoningOption;
use crate::render;
use crate::render_runtime::common::style::StyledLine;
use crate::types::RenderedChatLine;
use crate::utils::{build_welcome_card, APP_VERSION};
use crate::{TuiApp, CHAT_CONTENT_PADDING_LEFT, SPINNER_FRAMES, WELCOME_TIP_LINE};

const SESSION_INIT_MAX_ATTEMPTS: usize = 4;
const SESSION_INIT_RETRY_DELAY_MS: u64 = 250;

impl TuiApp {
    pub(crate) fn build(gateway_client: Option<Arc<dyn GatewayClient>>) -> Self {
        let mut app = Self {
            swarm: Default::default(),
            submitted_draft: None,
            input_buffer: String::new(),
            cursor_index: 0,
            pasted_blocks: Vec::new(),
            selected_pasted_block: None,
            pasted_image_attachments: Vec::new(),
            pasted_image_sequence: 0,
            pending_image_upload: None,
            pending_interrupt: None,
            startup_directory: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            current_project_root: None,
            current_project_id: None,
            current_model: String::new(),
            current_model_provider: String::new(),
            reasoning_effort_override: None,
            permission_override: None,
            default_permission_mode: None,
            session_usage: TokenUsage::default(),
            session_context_usage: None,
            turn_metrics: None,
            turn_metrics_live: false,
            available_model_info: vec![],
            available_models: vec![],
            session_id: None,
            resumed_session: false,
            model_request: Default::default(),
            native_session: false,
            connection_status: "disconnected".to_string(),
            right_panel_events: vec![],
            rendered_chat_lines: vec![],
            rendered_chat_cache_key: None,
            chat_content_rect: None,
            chat_viewport_height: 0,
            foreground_automation: Default::default(),
            automation_snapshot: None,
            automation_error: None,
            automation_edit: None,
            selected_automation: None,
            tasks_expanded: false,
            message_queue: MessageQueue {
                revision: 0,
                max_messages: 0,
                messages: Vec::new(),
            },
            session_subscription: None,
            session_event_cursor: None,
            session_history_expired: false,
            session_subscription_session_id: None,
            message_queue_retry_at: None,
            message_queue_turn_reconcile_pending: false,
            selected_queue_message: None,
            editing_queue_message_id: None,
            trace_event_count: 0,
            in_flight: false,
            received_output_delta: false,
            active_message: None,
            reconnected_without_event: false,
            retry_request: None,
            pending_session_connect: None,
            pending_session_task: None,
            pending_stream_connect: None,
            pending_turn_start: None,
            pending_stream_task: None,
            pending_reconnect: None,
            pending_stream: None,
            pending_command_update: None,
            pending_command_task: None,
            pending_session_usage_refresh: None,
            pending_session_usage_refresh_task: None,
            pending_shutdown_update: None,
            pending_shutdown_task: None,
            active_stream_turn_id: None,
            last_stream_sequence: None,
            last_stream_event_id: None,
            context_compaction_stage: None,
            status_hint: None,
            spinner_index: 0,
            stream_started_at: None,
            last_stream_event_at: None,
            gateway_client,
            model_picker: None,
            permission_picker: None,
            pending_user_action: None,
            session_picker: None,
            input_history: crate::input_history::InputHistoryState::default(),
            show_command_autocomplete: false,
            command_suggestions: Vec::new(),
            command_autocomplete_selected: 0,
            command_input_buffer: String::new(),
            show_skill_autocomplete: false,
            skill_suggestions: Vec::new(),
            skill_autocomplete_selected: 0,
            selected_skills: Vec::new(),
            shutdown_in_progress: false,
            shutdown_started_at: None,
            shutdown_slow_notice_reported: false,
            client_shutdown_completed: false,
            force_exit_without_shutdown: false,
            should_exit: false,
            left_panel_area: None,
            input_area: None,
            render_runtime: crate::render_runtime::runtime::engine::RenderRuntimeEngine::default(),
            terminal_footer_synced_for: None,
        };

        app.current_project_root = Some(app.startup_directory.clone());

        app.push_right_event("tui initialized".to_string());
        app
    }

    pub fn new_with_gateway_client(gateway_client: Arc<dyn GatewayClient>) -> Self {
        Self::build(Some(gateway_client))
    }

    pub(crate) fn current_model_selection(&self) -> Option<ModelSelection> {
        let model = self.current_model_info()?;
        let model_ref = ModelRef {
            provider: model.provider.clone(),
            id: model.model.id.clone(),
        };
        Some(ModelSelection {
            agent_options: None,
            model_ref,
            reasoning_effort: self.reasoning_effort_override.filter(|_| {
                model.selection_capabilities.reasoning != talos_sdk::ReasoningControl::None
            }),
        })
    }

    pub(crate) fn current_model_info(&self) -> Option<&ModelInfo> {
        self.available_model_info.iter().find(|model| {
            model.provider == self.current_model_provider && model.model.id == self.current_model
        })
    }

    pub(crate) fn model_info_for_ref(&self, model_ref: &ModelRef) -> Option<&ModelInfo> {
        self.available_model_info
            .iter()
            .find(|model| model.provider == model_ref.provider && model.model.id == model_ref.id)
    }

    pub(crate) fn set_current_model_selection(&mut self, selection: &ModelSelection) {
        self.current_model_provider = selection.model_ref.provider.clone();
        self.current_model = selection.model_ref.id.clone();
        self.reasoning_effort_override = selection.reasoning_effort;
    }

    pub(crate) fn set_reasoning_effort_override(&mut self, effort: Option<ReasoningEffort>) {
        self.reasoning_effort_override = if self.current_model_info().is_some_and(|model| {
            model.selection_capabilities.reasoning != talos_sdk::ReasoningControl::None
        }) {
            effort
        } else {
            None
        };
    }

    pub(crate) fn model_status_label(&self, model_ref: &ModelRef) -> String {
        let Some(model) = self.model_info_for_ref(model_ref) else {
            return format!("{}:{}", model_ref.provider, model_ref.id);
        };
        let current =
            model.provider == self.current_model_provider && model.model.id == self.current_model;
        let effort = if current {
            self.reasoning_effort_override
        } else {
            model.selection_capabilities.default_reasoning_effort
        };
        let mut label = model.provider_name.as_ref().map_or_else(
            || model.model.display_name().to_string(),
            |provider| format!("{provider} / {}", model.model.display_name()),
        );
        match model.selection_capabilities.reasoning {
            talos_sdk::ReasoningControl::None => {}
            talos_sdk::ReasoningControl::Toggle => {
                label.push_str(if effort.is_some() { " on" } else { " off" })
            }
            talos_sdk::ReasoningControl::Effort => {
                label.push(' ');
                label.push_str(
                    effort
                        .map(ReasoningOption::status_label_for)
                        .unwrap_or("none"),
                );
            }
        }
        label
    }

    pub(crate) fn current_model_status_label(&self) -> String {
        self.current_model_selection()
            .map(|selection| self.model_status_label(&selection.model_ref))
            .unwrap_or_default()
    }

    pub async fn initialize_session(&mut self) {
        self.connection_status = "connecting".to_string();
        self.push_right_event("connecting to embedded runtime".to_string());

        if let Err(err) = self.refresh_models_with_retry().await {
            self.push_system_notice(format!("Failed to load models from gateway: {}", err));
            self.connection_status = "error".to_string();
            return;
        }

        self.connection_status = "connected".to_string();
        self.push_right_event("draft chat ready".to_string());
        self.sync_session_header();
    }

    pub(crate) async fn shutdown_terminal_client(&mut self) -> talos_error::TalosResult<()> {
        self.pending_image_upload = None;
        self.pending_interrupt = None;
        self.pending_reconnect = None;
        if let (false, false, Some(client)) = (
            self.client_shutdown_completed,
            self.force_exit_without_shutdown,
            &self.gateway_client,
        ) {
            client.shutdown().await?;
        }
        Ok(())
    }

    async fn refresh_models_with_retry(&mut self) -> talos_error::TalosResult<()> {
        let mut last_error = None;
        for attempt in 1..=SESSION_INIT_MAX_ATTEMPTS {
            match self.refresh_models_from_gateway().await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    last_error = Some(err);
                    if attempt == SESSION_INIT_MAX_ATTEMPTS {
                        break;
                    }
                    self.push_right_event(format!(
                        "model load retry {}/{}",
                        attempt + 1,
                        SESSION_INIT_MAX_ATTEMPTS
                    ));
                    tokio::time::sleep(Duration::from_millis(SESSION_INIT_RETRY_DELAY_MS)).await;
                }
            }
        }
        Err(last_error.expect("retry loop should capture the final model load error"))
    }

    pub(crate) fn is_agent_working(&self) -> bool {
        self.in_flight
    }

    pub(crate) fn active_context_compaction_stage(&self) -> Option<ContextCompactionStage> {
        self.context_compaction_stage.filter(|stage| {
            matches!(
                stage,
                ContextCompactionStage::Preparing
                    | ContextCompactionStage::Summarizing
                    | ContextCompactionStage::RebuildingPrompt
                    | ContextCompactionStage::Trimming
            )
        })
    }

    pub(crate) fn context_compaction_in_flight(&self) -> bool {
        self.in_flight && self.active_message.is_none()
    }

    pub(crate) fn reject_input_while_context_compacting(&mut self) -> bool {
        if !self.context_compaction_in_flight() {
            return false;
        }
        self.show_status_hint("Context compacting... Please wait.", Duration::from_secs(2));
        true
    }

    pub(crate) fn thinking_spinner_line(&self, spinner_index: usize) -> RenderedChatLine {
        let color = render::helpers::spinning_color(spinner_index);
        let marker = SPINNER_FRAMES[spinner_index % SPINNER_FRAMES.len()];
        let text = format!("{marker} Brewing...");

        let display = Line::from(vec![Span::styled(
            text.clone(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )]);

        RenderedChatLine { display }
    }

    pub(crate) fn apply_session_snapshot(&mut self, session: &SessionInfo) {
        if let Some(agent_id) = &session.bound_agent_id {
            self.model_request.provider_kind = None;
            self.model_request.agent_id = Some(agent_id.clone());
        } else {
            self.model_request.provider_kind = Some(session.provider_kind);
            self.model_request.agent_id = None;
        }
        self.model_request.node_id = Some(session.node_id.clone());
        if self.session_id.as_deref() != Some(session.id.as_str()) {
            self.swarm = Default::default();
            self.foreground_automation = Default::default();
        }
        self.session_id = Some(session.id.clone());
        self.set_current_model_selection(&session.model_selection);
        self.native_session = session.model_selection.agent_options.is_some();
        self.permission_override = session.effective_mode;
        self.session_usage = session.usage.tokens.clone();
        self.session_context_usage = session.usage.context.clone();
        self.turn_metrics = None;
        self.turn_metrics_live = false;
        self.current_project_root = session
            .current_directory
            .clone()
            .or_else(|| Some(self.startup_directory.clone()));
        self.current_project_id = session.project_id.clone();
        self.sync_session_header();
        self.rebuild_chat_render_state_if_rect();
    }

    pub(crate) fn reset_chat_surface(&mut self) {
        self.swarm = Default::default();
        self.render_runtime.reset_transcript();
        self.sync_session_header();
        self.rendered_chat_lines.clear();
        self.right_panel_events.clear();
        self.rendered_chat_cache_key = None;
        self.active_message = None;
        self.retry_request = None;
        self.turn_metrics = None;
        self.turn_metrics_live = false;
        self.terminal_footer_synced_for = None;
        self.received_output_delta = false;
        self.input_history.clear();
        self.rebuild_chat_render_state_if_rect();
    }

    pub(crate) fn welcome_card(&self) -> String {
        let mut card = build_welcome_card(
            APP_VERSION,
            &self.current_model,
            self.current_project_root.as_deref(),
            self.permission_label(None),
            self.native_session,
        );
        card.push('\n');
        card.push_str(if self.native_session {
            " Tip: Type a message, Ctrl+V an image, or use /help /sessions /status /compact /clear /quit"
        } else {
            WELCOME_TIP_LINE
        });
        card
    }

    pub(crate) fn sync_session_header(&mut self) {
        self.render_runtime.set_session_header(
            self.welcome_card()
                .lines()
                .map(|line| StyledLine::plain(line.to_string()))
                .collect(),
        );
    }

    pub(crate) fn chat_content_rect(&self, chat_inner: Rect) -> Rect {
        let chat_columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(CHAT_CONTENT_PADDING_LEFT),
                Constraint::Min(1),
            ])
            .split(chat_inner);
        chat_columns[1]
    }
}

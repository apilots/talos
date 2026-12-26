use std::time::Instant;

use talos_error::TalosResult;
use talos_sdk::SkillSuggestion;
use tokio::sync::{mpsc, watch};
use tracing::error;

use crate::render_runtime::render::user_input_display;
use crate::utils::summarize_for_queue;
use crate::{TerminalTurnRequest, TuiApp};

pub(crate) struct PendingTurnStart {
    pub(crate) ack: watch::Receiver<Option<String>>,
    pub(crate) interrupted: bool,
}

impl TuiApp {
    pub(crate) async fn start_stream_for_message_with_skills(
        &mut self,
        user_message: String,
        skills: Vec<SkillSuggestion>,
        file_ids: Vec<String>,
    ) -> TalosResult<()> {
        let Some(client) = self.gateway_client.clone() else {
            self.push_system_notice("Gateway client unavailable.");
            return Ok(());
        };

        let session_id = match self.session_id.clone() {
            Some(session_id) => session_id,
            None => {
                let session_id = uuid::Uuid::new_v4().to_string();
                self.session_id = Some(session_id.clone());
                session_id
            }
        };
        let active_summary = if user_message.is_empty() {
            format!("{} attachment(s)", file_ids.len())
        } else {
            summarize_for_queue(&user_message)
        };
        let display_message = user_input_display(&user_message, &file_ids);
        let (model_selection, current_directory, project_id) = if self.resumed_session {
            (None, None, None)
        } else {
            (
                self.current_model_selection(),
                Some(self.startup_directory.clone()),
                self.current_project_id.clone(),
            )
        };
        let selected = crate::automation::foreground::selected_mode(&skills);
        let request = TerminalTurnRequest {
            provider_kind: (!self.resumed_session).then_some(talos_sdk::AgentProviderKind::Kernel),
            session_id: session_id.clone(),
            message: user_message,
            skills,
            file_ids,
            model_selection,
            current_directory,
            project_id,
            client_request_id: Some(format!("tui-{}", uuid::Uuid::new_v4().simple())),
        }
        .build();

        self.abort_pending_stream_task();
        self.foreground_automation.selected = selected;
        self.foreground_automation.accepted = None;
        self.in_flight = true;
        self.received_output_delta = false;
        self.active_message = Some(active_summary);
        self.submitted_draft = None;
        self.reconnected_without_event = false;
        self.retry_request = Some(request.clone());
        self.stream_started_at = Some(Instant::now());
        self.last_stream_event_at = Some(Instant::now());
        self.pending_stream = None;
        self.pending_stream_connect = None;
        self.active_stream_turn_id = None;
        self.last_stream_sequence = None;
        // Keep the pre-admission boundary even if Session notifications arrive before ACK.
        self.last_stream_event_id = self.session_event_cursor.clone();
        self.context_compaction_stage = None;

        self.render_runtime.append_user_input(display_message);
        self.request_chat_activity();
        self.dispatch_turn(client, request);
        Ok(())
    }

    pub(crate) fn dispatch_turn(
        &mut self,
        client: std::sync::Arc<dyn crate::GatewayClient>,
        request: talos_sdk::StartTurnRequest,
    ) {
        let session_id = request.session_id.clone();
        let (tx, rx) = mpsc::channel(1);
        self.pending_stream_connect = Some(rx);
        let since_event_id = self.last_stream_event_id.clone();
        let (accepted, ack) = watch::channel(None);
        self.pending_turn_start = Some(PendingTurnStart {
            ack,
            interrupted: false,
        });
        self.push_right_event(format!("message dispatched to session {}", session_id));

        let handle = tokio::spawn(async move {
            let result = match client.start_turn(request).await {
                Ok(turn_id) => {
                    if accepted.send(Some(turn_id.clone())).is_err() {
                        return;
                    }
                    client
                        .observe_turn(&session_id, Some(turn_id), since_event_id)
                        .await
                        .map(talos_sdk::TimelineEventStream::into_inner)
                }
                Err(error) => Err(error),
            };
            if tx.send(result).await.is_err() {
                error!(
                    session_id = %session_id,
                    "failed to deliver stream connection result to TUI task"
                );
            }
        });
        self.pending_stream_task = Some(handle);
    }

    pub(crate) fn abort_pending_stream_task(&mut self) {
        self.pending_reconnect = None;
        self.pending_turn_start = None;
        self.retry_request = None;
        if let Some(handle) = self.pending_stream_task.take() {
            handle.abort();
        }
    }

    pub(crate) fn finish_active_stream(
        &mut self,
        reason: &str,
        is_error: bool,
        keep_active_payload: bool,
    ) {
        self.foreground_automation.accepted = None;
        self.foreground_automation.selected = None;
        self.in_flight = false;
        self.turn_metrics_live = false;
        self.pending_stream_connect = None;
        self.pending_stream = None;
        self.abort_pending_stream_task();
        self.active_stream_turn_id = None;
        self.last_stream_sequence = None;
        self.last_stream_event_id = None;
        self.context_compaction_stage = None;
        self.stream_started_at = None;
        self.last_stream_event_at = None;
        self.active_message = None;
        if !keep_active_payload {
            self.submitted_draft = None;
        }
        self.push_right_event(if is_error {
            format!("stream finished with error: {}", reason)
        } else {
            format!("stream finished: {}", reason)
        });
    }
}

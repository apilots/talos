use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use talos_sdk::{
    PendingUserAction, QuestionAnswer, SandboxApprovalDecision, SandboxApprovalPresentation,
    UserActionParams, UserActionResponse, UserActionState,
};

use crate::render::frame::RenderFrame;
use crate::types::CommandUpdate;
use crate::TuiApp;
use tokio::sync::mpsc;
use tracing::error;

#[path = "user_action_form.rs"]
mod form;

/// Owns TUI-only selection and text-entry state for one server-owned user action.
#[derive(Debug, Clone)]
pub(crate) struct PendingActionState {
    pub(crate) turn_id: String,
    pub(crate) action: PendingUserAction,
    selected: usize,
    editing_other: bool,
    other_input: String,
    form_values: std::collections::BTreeMap<String, talos_sdk::ExternalFormValue>,
    form_choice: usize,
    pub(crate) submitting: bool,
    pub(crate) error: Option<String>,
    pub(crate) activity_generation: Option<u64>,
}

impl PendingActionState {
    pub(crate) fn new(turn_id: String, action: PendingUserAction) -> Self {
        let form_values = match &action.params {
            UserActionParams::ExternalForm(params) => params
                .fields
                .iter()
                .filter_map(|field| {
                    field
                        .kind
                        .default_value()
                        .map(|value| (field.name.clone(), value))
                })
                .collect(),
            _ => Default::default(),
        };
        Self {
            turn_id,
            action,
            selected: 0,
            editing_other: false,
            other_input: String::new(),
            form_values,
            form_choice: 0,
            submitting: false,
            error: None,
            activity_generation: None,
        }
    }

    pub(crate) fn move_selection(&mut self, direction: i32) {
        if self.submitting {
            return;
        }
        if self.editing_other {
            form::move_choice(self, direction);
            return;
        }
        let count = self.option_count();
        if count == 0 {
            return;
        }
        self.selected = if direction < 0 {
            self.selected.saturating_sub(1)
        } else {
            (self.selected + 1).min(count - 1)
        };
    }

    pub(crate) fn insert_char(&mut self, value: char) {
        if self.editing_other && !self.submitting && self.other_input.chars().count() < 1_000 {
            self.other_input.push(value);
        }
    }

    pub(crate) fn is_editing_other(&self) -> bool {
        self.editing_other
    }

    pub(crate) fn backspace(&mut self) {
        if self.editing_other && !self.submitting {
            self.other_input.pop();
        }
    }

    pub(crate) fn confirm(&mut self) -> Option<UserActionResponse> {
        if self.submitting || self.action.state != UserActionState::Pending {
            return None;
        }
        match &self.action.params {
            UserActionParams::ExternalForm(params) => {
                let params = params.clone();
                self.confirm_form(&params)
            }
            UserActionParams::ExternalUrl(_) => {
                Some(UserActionResponse::ExternalUrl(match self.selected {
                    0 => talos_sdk::ExternalUrlResponse::Accept,
                    1 => talos_sdk::ExternalUrlResponse::Decline,
                    _ => talos_sdk::ExternalUrlResponse::Cancelled,
                }))
            }
            UserActionParams::Question(params) => {
                if self.editing_other {
                    let text = self.other_input.trim();
                    if text.is_empty() {
                        return None;
                    }
                    return Some(UserActionResponse::Question(QuestionAnswer::FreeForm {
                        text: text.to_string(),
                    }));
                }
                if self.selected == params.options.len() {
                    self.editing_other = true;
                    return None;
                }
                params.options.get(self.selected).map(|option| {
                    UserActionResponse::Question(QuestionAnswer::SelectedOption {
                        option_id: option.id.clone(),
                    })
                })
            }
            UserActionParams::SandboxApproval(params) => params
                .available_decisions
                .get(self.selected)
                .copied()
                .map(UserActionResponse::SandboxApproval),
            UserActionParams::DynamicToolResult(_) => None,
            UserActionParams::ExternalPermission(params) => Some(
                UserActionResponse::ExternalPermission(match params.options.get(self.selected) {
                    Some(option) => talos_types::ExternalPermissionResponse::SelectedOption {
                        option_id: option.id.clone(),
                    },
                    None if self.selected == params.options.len() => {
                        talos_types::ExternalPermissionResponse::Cancelled
                    }
                    None => return None,
                }),
            ),
        }
    }

    pub(crate) fn render(&self, f: &mut impl RenderFrame, area: Rect) {
        let width = area.width.min(84);
        let height = area.height.min(18);
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Talos needs your input ")
            .style(Style::default().bg(Color::Rgb(33, 38, 49)).fg(Color::White));
        let inner = block.inner(popup);
        f.render_widget(block, popup);
        let lines = self.lines();
        let selected = lines
            .iter()
            .rposition(|line| {
                line.spans
                    .first()
                    .is_some_and(|span| span.content.starts_with('›'))
            })
            .unwrap_or(0);
        let scroll = selected.saturating_sub(usize::from(inner.height).saturating_sub(3));
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((scroll.min(u16::MAX as usize) as u16, 0)),
            inner,
        );
    }

    fn option_count(&self) -> usize {
        match &self.action.params {
            UserActionParams::Question(params) => params.options.len() + 1,
            UserActionParams::SandboxApproval(params) => params.available_decisions.len(),
            UserActionParams::DynamicToolResult(_) => 0,
            UserActionParams::ExternalPermission(params) => params.options.len() + 1,
            UserActionParams::ExternalForm(params) => params.fields.len() + 3,
            UserActionParams::ExternalUrl(_) => 3,
        }
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let mut lines = match &self.action.params {
            UserActionParams::ExternalForm(params) => form::lines(self, params),
            UserActionParams::ExternalUrl(params) => {
                let mut lines = vec![
                    Line::from(params.message.clone()),
                    Line::from(params.url.clone()),
                    Line::from(
                        "Accept allows this external interaction; open the displayed URL yourself.",
                    ),
                ];
                for (index, label) in ["Accept external interaction", "Decline", "Cancel"]
                    .iter()
                    .enumerate()
                {
                    lines.push(option_line(self.selected == index, label, ""));
                }
                lines
            }
            UserActionParams::Question(params) => {
                let mut lines = vec![
                    Line::from(Span::styled(
                        params.header.clone(),
                        Style::default().add_modifier(Modifier::BOLD),
                    )),
                    Line::from(params.question.clone()),
                    Line::from(""),
                ];
                for (index, option) in params.options.iter().enumerate() {
                    lines.push(option_line(
                        index == self.selected,
                        &option.label,
                        &option.description,
                    ));
                }
                lines.push(option_line(
                    self.selected == params.options.len(),
                    "Other",
                    "Enter a custom response",
                ));
                if self.editing_other {
                    lines.push(Line::from(format!("> {}", self.other_input)));
                }
                lines
            }
            UserActionParams::SandboxApproval(params) => {
                let mut lines = vec![
                    Line::from(Span::styled(
                        format!("Permission required for {}", params.tool_name),
                        Style::default().add_modifier(Modifier::BOLD),
                    )),
                    Line::from(approval_scope(&params.presentation)),
                    Line::from(""),
                ];
                for (index, decision) in params.available_decisions.iter().enumerate() {
                    lines.push(option_line(
                        index == self.selected,
                        decision_label(*decision),
                        "",
                    ));
                }
                lines
            }
            UserActionParams::DynamicToolResult(params) => vec![Line::from(format!(
                "{} is waiting for an external tool result.",
                params.tool_name
            ))],
            UserActionParams::ExternalPermission(params) => {
                let mut lines = vec![Line::from(params.title.clone())];
                if let Some(description) = &params.description {
                    lines.push(Line::from(description.clone()));
                }
                if let Some(subject) = params.subject.as_deref() {
                    lines.push(Line::from(match subject {
                        talos_types::ExternalPermissionSubject::ToolCall { call_id, title } => {
                            format!(
                                "{} ({call_id})",
                                title.as_deref().unwrap_or("External tool")
                            )
                        }
                        talos_types::ExternalPermissionSubject::Command {
                            command, cwd, ..
                        } => format!("{command}\n{cwd}"),
                        talos_types::ExternalPermissionSubject::Other { kind } => {
                            format!("External operation: {kind}")
                        }
                    }));
                }
                for (index, option) in params.options.iter().enumerate() {
                    lines.push(option_line(index == self.selected, &option.label, ""));
                }
                lines.push(option_line(
                    self.selected == params.options.len(),
                    "Cancel",
                    "Leave this request unapproved",
                ));
                lines
            }
        };
        if let Some(scope) = self.action.external_scope.as_deref() {
            let label = match scope {
                talos_types::ExternalInteractionScope::Session {
                    session_id,
                    tool_call_id,
                } => match tool_call_id {
                    Some(call_id) => format!("External session {session_id} · tool {call_id}"),
                    None => format!("External session {session_id}"),
                },
                talos_types::ExternalInteractionScope::Operation { operation_id } => {
                    format!("External operation {operation_id}")
                }
            };
            lines.insert(0, Line::from(label));
        }
        lines.push(Line::from(""));
        let footer = if self.submitting {
            "Submitting…"
        } else if self.editing_other {
            "Type response · Enter submit · Esc keeps the action pending"
        } else {
            "↑/↓ select · Enter submit · Esc keeps the action pending"
        };
        lines.push(Line::from(Span::styled(
            footer,
            Style::default().fg(Color::Gray),
        )));
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(
                error.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        lines
    }
}

fn option_line(selected: bool, label: &str, description: &str) -> Line<'static> {
    let marker = if selected { "›" } else { " " };
    Line::from(format!("{marker} {label}  {description}"))
}

fn approval_scope(presentation: &SandboxApprovalPresentation) -> String {
    match presentation {
        SandboxApprovalPresentation::Command { command, cwd, .. } => format!("{cwd}\n$ {command}"),
        SandboxApprovalPresentation::FileSystem { paths, .. } => paths.join(", "),
        SandboxApprovalPresentation::Network { scope } => scope.clone(),
    }
}

fn decision_label(decision: SandboxApprovalDecision) -> &'static str {
    match decision {
        SandboxApprovalDecision::AllowOnce => "Allow once",
        SandboxApprovalDecision::Deny => "Deny",
        SandboxApprovalDecision::Cancel => "Cancel",
    }
}

impl TuiApp {
    pub(crate) fn submit_pending_user_action(&mut self) {
        if self.pending_command_update.is_some() {
            self.show_status_hint(
                "Another command is still running.",
                std::time::Duration::from_secs(2),
            );
            return;
        }
        let Some(response) = self
            .pending_user_action
            .as_mut()
            .and_then(PendingActionState::confirm)
        else {
            return;
        };
        let Some(client) = self.gateway_client.clone() else {
            return;
        };
        let Some(state) = self.pending_user_action.as_mut() else {
            return;
        };
        state.submitting = true;
        state.error = None;
        let action_id = state.action.action_id.clone();
        if let Some(generation) = state.activity_generation {
            let external_url = if matches!(
                response,
                UserActionResponse::ExternalUrl(talos_sdk::ExternalUrlResponse::Accept)
            ) {
                match &state.action.params {
                    UserActionParams::ExternalUrl(params) => Some(params.url.clone()),
                    _ => None,
                }
            } else {
                None
            };
            let session_id = self.session_id.clone().unwrap_or_default();
            let request = talos_sdk::RespondSessionActivityRequest {
                session_id: session_id.clone(),
                generation,
                action_id: action_id.clone(),
                response,
            };
            let _ = self.spawn_command_task("responding to Agent request", async move {
                CommandUpdate::SessionActivityActionSubmitted {
                    session_id,
                    action_id,
                    external_url,
                    result: client.respond_session_activity(request).await,
                }
            });
            return;
        }
        let request = talos_sdk::SubmitTurnInputRequest {
            identity: talos_sdk::AgentTurnRef::new(
                self.session_id.clone().unwrap_or_default(),
                state.turn_id.clone(),
            ),
            input: talos_sdk::SubmitTurnInput::UserActionResponse {
                action_id: action_id.clone(),
                response,
            },
            client_request_id: None,
        };
        let _ = self.spawn_command_task("submitting user action", async move {
            CommandUpdate::UserActionSubmitted {
                action_id,
                result: client.submit_turn_input(request).await,
            }
        });
    }

    pub(crate) fn reconnect_after_user_action(&mut self) {
        let (Some(client), Some(session_id)) =
            (self.gateway_client.clone(), self.session_id.clone())
        else {
            return;
        };
        self.abort_pending_stream_task();
        let since_event_id = self.last_stream_event_id.clone();
        self.last_stream_sequence = None;
        let (tx, rx) = mpsc::channel(1);
        self.pending_stream_connect = Some(rx);
        self.in_flight = true;
        let handle = tokio::spawn(async move {
            let result = client
                .reconnect_active_turn_stream(&session_id, since_event_id)
                .await;
            if tx.send(result).await.is_err() {
                error!("failed to deliver resumed user-action stream to TUI task");
            }
        });
        self.pending_stream_task = Some(handle);
    }
}

#[cfg(test)]
#[path = "user_action_tests.rs"]
mod tests;

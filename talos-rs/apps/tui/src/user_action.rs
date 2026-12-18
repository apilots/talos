use std::cell::Cell;

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use talos_sdk::{
    ExternalPermissionResponse, ExternalPermissionSubject, PendingUserAction, QuestionAnswer,
    SandboxApprovalDecision, SandboxApprovalPresentation, UserActionParams, UserActionResponse,
    UserActionState,
};

use crate::render::frame::RenderFrame;
use crate::types::CommandUpdate;
use crate::TuiApp;
use tokio::sync::mpsc;
use tracing::error;

/// Owns TUI-only selection and text-entry state for one server-owned user action.
#[derive(Debug, Clone)]
pub(crate) struct PendingActionState {
    pub(crate) turn_id: String,
    pub(crate) action: PendingUserAction,
    selected: usize,
    content_scroll: Cell<usize>,
    content_scroll_max: Cell<usize>,
    content_page_size: Cell<usize>,
    session_send_controls_visible: Cell<bool>,
    editing_other: bool,
    other_input: String,
    pub(crate) submitting: bool,
    pub(crate) error: Option<String>,
}

impl PendingActionState {
    pub(crate) fn new(turn_id: String, action: PendingUserAction) -> Self {
        Self {
            turn_id,
            action,
            selected: 0,
            content_scroll: Cell::new(0),
            content_scroll_max: Cell::new(0),
            content_page_size: Cell::new(1),
            session_send_controls_visible: Cell::new(false),
            editing_other: false,
            other_input: String::new(),
            submitting: false,
            error: None,
        }
    }

    pub(crate) fn move_selection(&mut self, direction: i32) {
        if self.submitting || self.editing_other {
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

    pub(crate) fn scroll_content(&mut self, direction: i32) {
        if !matches!(&self.action.params, UserActionParams::SandboxApproval(params)
            if matches!(params.presentation, SandboxApprovalPresentation::SessionSend { .. }))
        {
            return;
        }
        let current = self.content_scroll.get();
        let distance = if direction == i32::MIN || direction == i32::MAX {
            usize::MAX
        } else {
            self.content_page_size.get()
        };
        self.content_scroll.set(if direction < 0 {
            current.saturating_sub(distance)
        } else {
            current
                .saturating_add(distance)
                .min(self.content_scroll_max.get())
        });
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
            UserActionParams::SandboxApproval(params) => {
                if matches!(
                    params.presentation,
                    SandboxApprovalPresentation::SessionSend { .. }
                ) && !self.session_send_controls_visible.get()
                {
                    return None;
                }
                params
                    .available_decisions
                    .get(self.selected)
                    .copied()
                    .map(UserActionResponse::SandboxApproval)
            }
            UserActionParams::ExternalPermission(params) => Some(
                UserActionResponse::ExternalPermission(params.options.get(self.selected).map_or(
                    ExternalPermissionResponse::Cancelled,
                    |option| ExternalPermissionResponse::SelectedOption {
                        option_id: option.id.clone(),
                    },
                )),
            ),
            UserActionParams::DynamicToolResult(_) | UserActionParams::Form(_) => None,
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
        if let UserActionParams::SandboxApproval(params) = &self.action.params {
            if matches!(
                params.presentation,
                SandboxApprovalPresentation::SessionSend { .. }
            ) {
                self.render_session_send(f, inner, params);
                return;
            }
        }
        f.render_widget(
            Paragraph::new(self.lines()).wrap(Wrap { trim: false }),
            inner,
        );
    }

    fn render_session_send(
        &self,
        f: &mut impl RenderFrame,
        area: Rect,
        params: &talos_sdk::SandboxApprovalParams,
    ) {
        let footer_height =
            (params.available_decisions.len() as u16 + 3 + u16::from(self.error.is_some()))
                .min(area.height);
        self.session_send_controls_visible
            .set(area.height >= footer_height.saturating_add(2) && area.width >= 12);
        if !self.session_send_controls_visible.get() {
            f.render_widget(
                Paragraph::new("Enlarge the terminal to review this send.")
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }
        let content_height = area.height.saturating_sub(footer_height + 1);
        self.content_page_size
            .set(usize::from(content_height.saturating_sub(1).max(1)));
        f.render_widget(
            Paragraph::new(format!("Permission required for {}", params.tool_name))
                .style(Style::default().add_modifier(Modifier::BOLD)),
            Rect::new(area.x, area.y, area.width, 1.min(area.height)),
        );
        let lines = approval_scope(&params.presentation)
            .split('\n')
            .flat_map(|line| {
                crate::utils::wrap_line_visual(Line::from(line.to_owned()), area.width as usize)
            })
            .collect::<Vec<_>>();
        let maximum = lines.len().saturating_sub(content_height as usize);
        self.content_scroll_max.set(maximum);
        let scroll = self.content_scroll.get().min(maximum);
        self.content_scroll.set(scroll);
        f.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(scroll)
                    .take(content_height as usize)
                    .collect::<Vec<_>>(),
            ),
            Rect::new(area.x, area.y.saturating_add(1), area.width, content_height),
        );
        let mut footer = params
            .available_decisions
            .iter()
            .enumerate()
            .map(|(index, decision)| {
                option_line(index == self.selected, decision_label(*decision), "")
            })
            .collect::<Vec<_>>();
        footer.push(Line::from(format!(
            "PageUp/PageDown scroll · Home/End · {scroll}/{maximum}"
        )));
        footer.push(Line::from(if self.submitting {
            "Submitting…"
        } else {
            "↑/↓ select · Enter submit"
        }));
        footer.push(Line::from("Esc keeps the action pending"));
        if let Some(error) = &self.error {
            footer.push(Line::from(Span::styled(
                error.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        f.render_widget(
            Paragraph::new(footer),
            Rect::new(
                area.x,
                area.y
                    .saturating_add(area.height.saturating_sub(footer_height)),
                area.width,
                footer_height,
            ),
        );
    }

    fn option_count(&self) -> usize {
        match &self.action.params {
            UserActionParams::Question(params) => params.options.len() + 1,
            UserActionParams::SandboxApproval(params) => params.available_decisions.len(),
            UserActionParams::ExternalPermission(params) => params.options.len() + 1,
            UserActionParams::DynamicToolResult(_) | UserActionParams::Form(_) => 0,
        }
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let mut lines = match &self.action.params {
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
            UserActionParams::ExternalPermission(params) => {
                let mut lines = vec![Line::from(Span::styled(
                    params.title.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ))];
                if let Some(description) = &params.description {
                    lines.push(Line::from(description.clone()));
                }
                if let Some(subject) = params.subject.as_deref() {
                    match subject {
                        ExternalPermissionSubject::Command { command, cwd, .. } => {
                            lines.push(Line::from(format!("{cwd}\n$ {command}")))
                        }
                        ExternalPermissionSubject::ToolCall {
                            title: Some(title), ..
                        } => lines.push(Line::from(title.clone())),
                        _ => {}
                    }
                }
                for (index, option) in params.options.iter().enumerate() {
                    lines.push(option_line(index == self.selected, &option.label, ""));
                }
                lines.push(option_line(
                    self.selected == params.options.len(),
                    "Cancel",
                    "",
                ));
                lines
            }
            UserActionParams::Form(params) => vec![Line::from(format!(
                "Form \"{}\" requires Web or Desktop input.",
                params.title
            ))],
            UserActionParams::DynamicToolResult(params) => vec![Line::from(format!(
                "{} is waiting for an external tool result.",
                params.tool_name
            ))],
        };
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
        SandboxApprovalPresentation::SessionSend { session_id, input } => {
            let content = match input {
                talos_sdk::SessionSendInput::Text { text } => text.clone(),
                talos_sdk::SessionSendInput::Forward { turn, message_id } => format!(
                    "Forward {}/{}/{}",
                    turn.session_id, turn.turn_id, message_id
                ),
            };
            format!("Send to Session {session_id}\n{content}")
        }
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
        let turn_id = self
            .pending_user_action
            .as_ref()
            .map(|action| action.turn_id.clone())
            .or_else(|| self.active_stream_turn_id.clone());
        self.active_stream_turn_id = turn_id.clone();
        self.last_stream_sequence = None;
        let (tx, rx) = mpsc::channel(1);
        self.pending_stream_connect = Some(rx);
        self.in_flight = true;
        let handle = tokio::spawn(async move {
            let result = client
                .observe_turn(&session_id, turn_id, since_event_id)
                .await
                .map(talos_sdk::TimelineEventStream::into_inner);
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

#[cfg(test)]
#[path = "user_action_session_send_tests.rs"]
mod session_send_tests;

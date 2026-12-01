//! Transient selection for the existing Session activity cancellation route.
use crate::{render::frame::RenderFrame, types::CommandUpdate, TuiApp};
use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};
use std::time::Duration;
use talos_sdk::{
    AgentActivityScope, AgentActivityTarget, AgentForegroundState, AgentSessionActivityEvent,
    AgentSessionConnectionState, AgentSessionTerminal, AgentSessionTool,
    CancelSessionActivityRequest,
};

#[derive(Debug, Clone)]
struct ActivityEntry {
    target: AgentActivityTarget,
    label: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ActivityPickerState {
    pub(crate) session_id: String,
    pub(crate) generation: u64,
    entries: Vec<ActivityEntry>,
    selected: Option<usize>,
    pub(crate) submitting: bool,
    pub(crate) error: Option<String>,
    pub(crate) receipt: Option<String>,
    query_error: Option<String>,
}
impl ActivityPickerState {
    fn new(snapshot: &AgentSessionActivityEvent) -> Self {
        let entries = cancellation_entries(snapshot);
        Self {
            session_id: snapshot.cursor.session_id.clone(),
            generation: snapshot.cursor.generation,
            selected: (!entries.is_empty()).then_some(0),
            entries,
            submitting: false,
            error: None,
            receipt: None,
            query_error: None,
        }
    }
    pub(crate) fn invalidate_observation(&mut self, message: String) {
        self.refresh(None);
        self.query_error = Some(format!("{message} Waiting for a fresh activity snapshot."));
    }
    pub(crate) fn refresh(&mut self, snapshot: Option<&AgentSessionActivityEvent>) {
        self.query_error = None;
        let selected = self.selected_target();
        self.entries = snapshot.map(cancellation_entries).unwrap_or_default();
        self.selected = selected
            .and_then(|target| self.entries.iter().position(|entry| entry.target == target));
        if let Some(snapshot) = snapshot {
            if self.generation != snapshot.cursor.generation {
                self.submitting = false;
                self.selected = None;
                self.receipt = None;
                self.error = Some("Agent activity restarted. Select an activity again.".into());
            }
            self.generation = snapshot.cursor.generation;
        }
    }
    pub(crate) fn finish(
        &mut self,
        target: &AgentActivityTarget,
        result: talos_sdk::TalosResult<()>,
    ) {
        self.submitting = false;
        let label = self
            .entries
            .iter()
            .find(|entry| &entry.target == target)
            .map_or("Agent activity", |entry| entry.label.as_str());
        match result {
            Ok(()) => {
                self.receipt = Some(format!(
                    "Cancellation requested for {label}. Waiting for the Agent's update."
                ))
            }
            Err(error) => {
                self.error = Some(format!(
                    "{label}: {} Press Enter to retry.",
                    error.to_api_error().message
                ))
            }
        }
    }
    pub(crate) fn move_selection(&mut self, direction: i32) {
        self.error = None;
        self.receipt = None;
        if self.entries.is_empty() {
            self.selected = None;
            return;
        }
        self.selected = Some(match self.selected {
            None => 0,
            Some(index) if direction < 0 => index.saturating_sub(1),
            Some(index) => (index + 1).min(self.entries.len() - 1),
        });
    }
    fn selected_target(&self) -> Option<AgentActivityTarget> {
        self.selected
            .and_then(|index| self.entries.get(index))
            .map(|entry| entry.target.clone())
    }
    pub(crate) fn render(&self, frame: &mut impl RenderFrame, area: Rect) {
        let width = area.width.min(90);
        let height = ((self.entries.len().max(1) + 6).min(18) as u16).min(area.height);
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Agent activity · request cancellation ");
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let list_height = inner.height.saturating_sub(3);
        if self.entries.is_empty() {
            frame.render_widget(
                Paragraph::new("No connected, cancellable Agent activity."),
                Rect::new(inner.x, inner.y, inner.width, list_height),
            );
        } else {
            let mut state = ListState::default();
            state.select(self.selected);
            let items = self
                .entries
                .iter()
                .map(|entry| ListItem::new(Line::from(entry.label.clone())))
                .collect::<Vec<_>>();
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_symbol("› ")
                    .highlight_style(Style::default().fg(Color::Cyan)),
                Rect::new(inner.x, inner.y, inner.width, list_height),
                &mut state,
            );
        }
        let message = if let Some(error) = &self.query_error {
            error
        } else if self.submitting {
            "Sending cancellation request…"
        } else if let Some(error) = &self.error {
            error
        } else if let Some(receipt) = &self.receipt {
            receipt
        } else {
            "↑/↓ select · Enter request cancellation · Esc close"
        };
        let message = crate::utils::wrap_line_visual(
            Line::from(message.to_owned()),
            usize::from(inner.width),
        );
        frame.render_widget(
            Paragraph::new(message).style(Style::default().fg(
                if self.error.is_some() || self.query_error.is_some() {
                    Color::Red
                } else {
                    Color::Gray
                },
            )),
            Rect::new(
                inner.x,
                inner.y.saturating_add(list_height),
                inner.width,
                inner.height.saturating_sub(list_height),
            ),
        );
    }
}
fn foreground_active(state: AgentForegroundState) -> bool {
    matches!(
        state,
        AgentForegroundState::Running | AgentForegroundState::RequiresAction
    )
}
fn foreground_label(state: AgentForegroundState) -> &'static str {
    match state {
        AgentForegroundState::Running => "running",
        AgentForegroundState::RequiresAction => "requires input",
        AgentForegroundState::Idle => "idle",
        AgentForegroundState::Unknown => "unknown",
    }
}
fn add_entities(
    entries: &mut Vec<ActivityEntry>,
    scope: AgentActivityScope,
    prefix: &str,
    tools: &[AgentSessionTool],
    terminals: &[AgentSessionTerminal],
) {
    for tool in tools
        .iter()
        .filter(|tool| tool.cancellable && !tool.status.is_terminal())
    {
        entries.push(ActivityEntry {
            target: AgentActivityTarget::ToolCall {
                scope: scope.clone(),
                tool_call_id: tool.tool_call_id.clone(),
            },
            label: format!(
                "{prefix}Tool: {}",
                tool.title.as_deref().unwrap_or(&tool.tool_call_id)
            ),
        });
    }
    for terminal in terminals
        .iter()
        .filter(|terminal| terminal.cancellable && terminal.exit_status.is_none())
    {
        entries.push(ActivityEntry {
            target: AgentActivityTarget::Terminal {
                scope: scope.clone(),
                terminal_id: terminal.terminal_id.clone(),
            },
            label: format!(
                "{prefix}Terminal: {}",
                terminal.command.as_deref().unwrap_or(&terminal.terminal_id)
            ),
        });
    }
}
fn cancellation_entries(snapshot: &AgentSessionActivityEvent) -> Vec<ActivityEntry> {
    let activity = &snapshot.activity;
    if activity.connection != AgentSessionConnectionState::Connected {
        return Vec::new();
    }
    let mut entries = Vec::new();
    if foreground_active(activity.foreground) {
        entries.push(ActivityEntry {
            target: AgentActivityTarget::Foreground,
            label: format!("Foreground: {}", foreground_label(activity.foreground)),
        });
    }
    add_entities(
        &mut entries,
        AgentActivityScope::Root,
        "",
        &activity.tools,
        &activity.terminals,
    );
    for child in &activity.children {
        let name = child.title.as_deref().unwrap_or(&child.session_id);
        if child.cancellable && foreground_active(child.foreground) {
            entries.push(ActivityEntry {
                target: AgentActivityTarget::Child {
                    session_id: child.session_id.clone(),
                },
                label: format!("Child: {name} ({})", foreground_label(child.foreground)),
            });
        }
        add_entities(
            &mut entries,
            AgentActivityScope::Child {
                session_id: child.session_id.clone(),
            },
            &format!("Child {name} · "),
            &child.tools,
            &child.terminals,
        );
    }
    entries
}
impl TuiApp {
    pub(crate) fn cancellable_session_activity_count(&self) -> usize {
        if self.session_activity.observation_error().is_some() {
            return 0;
        }
        self.session_activity
            .latest
            .as_ref()
            .filter(|snapshot| {
                self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
            })
            .map_or(0, |snapshot| cancellation_entries(snapshot).len())
    }
    pub(crate) fn toggle_session_activity_picker(&mut self) {
        if self.session_activity.picker.is_some() {
            self.session_activity.picker = None;
            return;
        }
        if self.session_activity.details.is_some()
            || self.pending_user_action.is_some()
            || self.model_picker.is_some()
            || self.permission_picker.is_some()
            || self.session_picker.is_some()
        {
            return;
        }
        if let Some(error) = self.session_activity.observation_error().map(str::to_owned) {
            self.show_status_hint(
                format!("{error} Waiting for a fresh activity snapshot."),
                Duration::from_secs(3),
            );
            return;
        }
        let Some(snapshot) = self.session_activity.latest.as_ref().filter(|snapshot| {
            self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
        }) else {
            self.show_status_hint(
                "Agent activity is not available yet. Try again shortly.",
                Duration::from_secs(3),
            );
            return;
        };
        self.session_activity.picker = Some(ActivityPickerState::new(snapshot));
        self.show_command_autocomplete = false;
        self.show_skill_autocomplete = false;
    }
    pub(crate) fn cancel_selected_session_activity(&mut self) {
        if let Some(error) = self.session_activity.observation_error().map(str::to_owned) {
            if let Some(picker) = self.session_activity.picker.as_mut() {
                picker.invalidate_observation(error);
            }
            return;
        }
        if self.pending_command_update.is_some() {
            self.show_status_hint("Another command is still running.", Duration::from_secs(2));
            return;
        }
        let Some(picker) = self
            .session_activity
            .picker
            .as_mut()
            .filter(|picker| !picker.submitting)
        else {
            return;
        };
        let Some(target) = picker.selected_target() else {
            return;
        };
        let Some(snapshot) = self.session_activity.latest.as_ref().filter(|snapshot| {
            self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
                && picker.session_id == snapshot.cursor.session_id
        }) else {
            picker.error = Some("Agent activity has changed. Reopen the activity picker.".into());
            return;
        };
        if picker.generation != snapshot.cursor.generation {
            picker.refresh(Some(snapshot));
            picker.error = Some("Agent activity restarted. Select an activity again.".into());
            return;
        }
        if !cancellation_entries(snapshot)
            .iter()
            .any(|entry| entry.target == target)
        {
            picker.refresh(Some(snapshot));
            picker.error = Some("The selected activity is no longer cancellable.".into());
            return;
        }
        let Some(client) = self.gateway_client.clone() else {
            picker.error = Some("Activity cancellation requires a connected gateway.".into());
            return;
        };
        let request = CancelSessionActivityRequest {
            session_id: picker.session_id.clone(),
            generation: snapshot.cursor.generation,
            target,
        };
        picker.generation = request.generation;
        picker.submitting = true;
        picker.error = None;
        picker.receipt = None;
        if let Err(error) =
            self.spawn_command_task("Request Agent activity cancellation", async move {
                let result = client.cancel_session_activity(request.clone()).await;
                CommandUpdate::SessionActivityCancelled {
                    session_id: request.session_id,
                    generation: request.generation,
                    target: request.target,
                    result,
                }
            })
        {
            if let Some(picker) = self.session_activity.picker.as_mut() {
                picker.submitting = false;
                picker.error = Some(error.to_api_error().message);
            }
        }
    }
}

#[cfg(test)]
#[path = "session_activity_controls_tests.rs"]
mod tests;

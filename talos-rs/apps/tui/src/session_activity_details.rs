//! Read-only view borrowing the current owning Session activity snapshot.
use crate::{
    render::frame::RenderFrame,
    render_runtime::render::{history::user_content_text, tool_projection::tool_detail_lines},
    TuiApp,
};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph},
};
use std::time::Duration;
use talos_sdk::*;
use talos_types::talos::TalosFileChangeOperation;

#[derive(Debug, Default)]
pub(crate) struct ActivityDetailsState {
    pub(crate) scroll: usize,
}
pub(crate) enum ActivityDetailsScroll {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Start,
    End,
}

fn safe_text(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    let plain = strip_ansi_escapes::strip_str(decoded.as_ref());
    plain
        .chars()
        .filter(|character| !character.is_control() || matches!(*character, '\n' | '\t' | '\r'))
        .collect::<String>()
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ")
}
fn text_bytes(lines: &mut Vec<Line<'static>>, value: &[u8]) {
    lines.extend(
        safe_text(value)
            .lines()
            .map(|line| Line::from(line.to_owned())),
    );
}
fn text(lines: &mut Vec<Line<'static>>, value: &str) {
    text_bytes(lines, value.as_bytes());
}
fn heading(lines: &mut Vec<Line<'static>>, value: &str) {
    lines.push(Line::from(""));
    lines.extend(safe_text(value.as_bytes()).lines().map(|line| {
        Line::styled(
            line.to_owned(),
            Style::default().add_modifier(Modifier::BOLD),
        )
    }));
}
fn foreground(state: AgentForegroundState) -> &'static str {
    match state {
        AgentForegroundState::Running => "running",
        AgentForegroundState::RequiresAction => "requires input",
        AgentForegroundState::Idle => "idle",
        AgentForegroundState::Unknown => "not reported",
    }
}
fn tool_status(status: AgentSessionToolStatus) -> &'static str {
    match status {
        AgentSessionToolStatus::Pending => "pending",
        AgentSessionToolStatus::Running => "running",
        AgentSessionToolStatus::Paused => "paused",
        AgentSessionToolStatus::Completed => "completed",
        AgentSessionToolStatus::Failed => "failed",
        AgentSessionToolStatus::Cancelled => "cancelled",
    }
}
fn parameters(lines: &mut Vec<Line<'static>>, value: &serde_json::Value) {
    text(lines, "Parameters:");
    let rendered = serde_json::to_string_pretty(value).expect("JSON values can be serialized");
    text(lines, &rendered);
}
fn content(
    lines: &mut Vec<Line<'static>>,
    name: &str,
    call_id: &str,
    items: &[TalosContentItem],
    failed: bool,
) {
    for item in items {
        if let TalosContentItem::Diff { files } = item {
            for file in files {
                let operation = match file.operation {
                    Some(TalosFileChangeOperation::Add) => "Added",
                    Some(TalosFileChangeOperation::Delete) => "Deleted",
                    Some(TalosFileChangeOperation::Modify) => "Modified",
                    Some(TalosFileChangeOperation::Move) => "Moved",
                    Some(TalosFileChangeOperation::Copy) => "Copied",
                    None => "Changed",
                };
                text(lines, &format!("{operation}: {}", file.path));
            }
        }
        for line in tool_detail_lines(name, call_id, std::slice::from_ref(item), failed) {
            text(lines, &line.plain_text());
        }
    }
}
fn block(lines: &mut Vec<Line<'static>>, value: &AgentMessageBlockContent) {
    match value {
        AgentMessageBlockContent::AssistantText(value) => text(lines, &value.text),
        AgentMessageBlockContent::Reasoning(value) => text(lines, &value.text),
        AgentMessageBlockContent::UserContent(value) => text(lines, &user_content_text(value)),
        AgentMessageBlockContent::ToolCall(value) => {
            heading(lines, &format!("Tool: {}", value.name));
            match &value.arguments {
                AgentToolCallArguments::Complete { value } => parameters(lines, value.as_inner()),
                AgentToolCallArguments::Streaming { .. } => {
                    text(lines, "Parameters are still arriving.")
                }
            }
            for progress in &value.progress {
                text(lines, &progress.text);
            }
        }
        AgentMessageBlockContent::ToolResult(value) => content(
            lines,
            &value.tool_name,
            &value.call_id,
            &value.content,
            value.is_error,
        ),
        AgentMessageBlockContent::Attachment(value) => text(
            lines,
            &format!(
                "Attachment: {} ({}, file {})",
                value.label, value.mime_type, value.file_id
            ),
        ),
        AgentMessageBlockContent::ResourceReference(value) => text(
            lines,
            &format!(
                "Resource: {} · {}",
                value.title.as_deref().unwrap_or("External resource"),
                value.uri
            ),
        ),
        AgentMessageBlockContent::ExecutionSummary(value) => text(lines, &value.text),
        AgentMessageBlockContent::ContextCompaction(value) => text(
            lines,
            value
                .message
                .as_deref()
                .unwrap_or("Context compaction update"),
        ),
        AgentMessageBlockContent::SystemNotice(value) => text(lines, value.message()),
    }
}
fn messages(lines: &mut Vec<Line<'static>>, values: &[AgentSessionMessage], truncated: bool) {
    if truncated {
        text(lines, "Earlier messages are not retained in this snapshot.");
    }
    for value in values {
        heading(
            lines,
            match value.kind {
                AgentSessionMessageKind::User => "User",
                AgentSessionMessageKind::Assistant => "Assistant",
                AgentSessionMessageKind::Reasoning => "Reasoning",
            },
        );
        if value.blocks.is_empty() {
            text(lines, "[No message content retained in this snapshot]");
        }
        for value in &value.blocks {
            block(lines, value);
        }
        if value.truncated {
            text(lines, "[Message content truncated]");
        }
    }
}
fn tools(lines: &mut Vec<Line<'static>>, values: &[AgentSessionTool]) {
    for value in values {
        heading(
            lines,
            &format!(
                "Tool: {} · {}",
                value.title.as_deref().unwrap_or(&value.tool_call_id),
                tool_status(value.status)
            ),
        );
        if let Some(arguments) = &value.arguments {
            parameters(lines, arguments.as_inner());
        }
        for location in &value.locations {
            text(
                lines,
                &match location.line {
                    Some(line) => format!("Location: {}:{line}", location.path),
                    None => format!("Location: {}", location.path),
                },
            );
        }
        for reference in &value.references {
            text(
                lines,
                &match reference {
                    AgentToolReference::Terminal { terminal_id } => {
                        format!("Uses terminal: {terminal_id}")
                    }
                    AgentToolReference::Child { session_id } => format!("Uses child: {session_id}"),
                },
            );
        }
        if let Some(result) = &value.result {
            content(
                lines,
                &result.tool_name,
                &result.call_id,
                &result.content,
                result.is_error,
            );
        }
    }
}
fn terminals(lines: &mut Vec<Line<'static>>, values: &[AgentSessionTerminal]) {
    for value in values {
        heading(
            lines,
            &format!(
                "Terminal: {}",
                value.command.as_deref().unwrap_or(&value.terminal_id)
            ),
        );
        if let Some(cwd) = &value.cwd {
            text(lines, &format!("Directory: {cwd}"));
        }
        if value.output_truncated {
            text(
                lines,
                "[Earlier terminal output truncated; retained tail follows]",
            );
        }
        text_bytes(lines, &value.output);
        if let Some(exit) = &value.exit_status {
            text(
                lines,
                &format!(
                    "Exited · code {} · signal {}",
                    exit.exit_code
                        .map_or_else(|| "not reported".into(), |code| code.to_string()),
                    exit.signal.as_deref().unwrap_or("not reported")
                ),
            );
        } else {
            text(lines, "Exit not reported");
        }
        if let Some(size) = &value.size {
            text(
                lines,
                &format!("Size: {} columns × {} rows", size.columns, size.rows),
            );
        }
    }
}
fn number(value: Option<u64>) -> String {
    value.map_or_else(|| "not reported".into(), |value| value.to_string())
}
fn presentation(lines: &mut Vec<Line<'static>>, value: &AgentSessionPresentation) {
    for plan in &value.plans {
        heading(lines, "Plan");
        match &plan.content {
            AgentSessionPlanContent::Markdown(value) => text(lines, value),
            AgentSessionPlanContent::Unsupported { kind } => {
                text(lines, &format!("Plan format not supported: {kind}"))
            }
            AgentSessionPlanContent::Items(items) => {
                for item in items {
                    let status = match &item.status {
                        AgentSessionPlanStatus::Pending => "pending",
                        AgentSessionPlanStatus::Running => "running",
                        AgentSessionPlanStatus::Completed => "completed",
                        AgentSessionPlanStatus::Cancelled => "cancelled",
                        AgentSessionPlanStatus::Other(value) => value,
                    };
                    let priority = match &item.priority {
                        AgentSessionPlanPriority::High => "high",
                        AgentSessionPlanPriority::Medium => "medium",
                        AgentSessionPlanPriority::Low => "low",
                        AgentSessionPlanPriority::Other(value) => value,
                    };
                    text(
                        lines,
                        &format!("[{status}; {priority} priority] {}", item.content),
                    );
                }
            }
        }
    }
    if let Some(usage) = &value.usage {
        heading(lines, "Agent-reported usage");
        text(
            lines,
            &format!(
                "Context tokens: {} used / {} capacity",
                number(usage.used),
                number(usage.size)
            ),
        );
        if let Some(tokens) = &usage.tokens {
            text(
                lines,
                &format!(
                    "Tokens: input {} · output {} · total {} · reasoning {}",
                    number(tokens.input_tokens),
                    number(tokens.output_tokens),
                    number(tokens.total_tokens),
                    number(tokens.thought_tokens)
                ),
            );
            text(
                lines,
                &format!(
                    "Cached tokens: read {} · write {}",
                    number(tokens.cached_read_tokens),
                    number(tokens.cached_write_tokens)
                ),
            );
        }
        if let Some(cost) = &usage.cost {
            text(
                lines,
                &format!(
                    "Reported cost: {} {} (separate from Talos billing)",
                    cost.amount, cost.currency
                ),
            );
        }
    }
    for notice in &value.notices {
        let severity = match &notice.severity {
            AgentSessionNoticeSeverity::Info => "Info",
            AgentSessionNoticeSeverity::Warning => "Warning",
            AgentSessionNoticeSeverity::Error => "Error",
            AgentSessionNoticeSeverity::Other(value) => value,
        };
        heading(lines, &format!("{severity}: {}", notice.title));
        if let Some(description) = &notice.description {
            text(lines, description);
        }
    }
    for compaction in &value.compactions {
        let status = match &compaction.status {
            AgentSessionCompactionStatus::Running => "running",
            AgentSessionCompactionStatus::Completed => "completed",
            AgentSessionCompactionStatus::Failed => "failed",
            AgentSessionCompactionStatus::Cancelled => "cancelled",
            AgentSessionCompactionStatus::Other(value) => value,
        };
        heading(lines, &format!("Compaction: {status}"));
        content(lines, "Compaction summary", "", &compaction.summary, false);
        if let Some(error) = &compaction.error {
            text(lines, error);
        }
    }
}
fn background(lines: &mut Vec<Line<'static>>, value: Option<&[AgentBackgroundWork]>) {
    match value {
        None => text(lines, "Background work: not reported"),
        Some([]) => text(lines, "Background work: none"),
        Some(values) => {
            for value in values {
                text(
                    lines,
                    &match value {
                        AgentBackgroundWork::ToolCall { tool_call_id } => {
                            format!("Background tool: {tool_call_id}")
                        }
                        AgentBackgroundWork::Terminal { terminal_id } => {
                            format!("Background terminal: {terminal_id}")
                        }
                        AgentBackgroundWork::Child { session_id } => {
                            format!("Background child: {session_id}")
                        }
                        AgentBackgroundWork::Other { kind } => format!("Background work: {kind}"),
                    },
                );
            }
        }
    }
}
fn detail_lines(
    snapshot: &AgentSessionActivityEvent,
    error: Option<&str>,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(error) = error {
        text(
            &mut lines,
            &format!("Observation unavailable: {error}. Showing the last received snapshot."),
        );
    }
    let value = &snapshot.activity;
    let connection = match value.connection {
        AgentSessionConnectionState::Connected => "connected",
        AgentSessionConnectionState::Disconnected => "disconnected",
        AgentSessionConnectionState::Unknown => "not reported",
    };
    heading(
        &mut lines,
        &format!(
            "Root Agent · {} · connection {connection}",
            foreground(value.foreground)
        ),
    );
    background(&mut lines, value.background.as_deref());
    messages(&mut lines, &value.messages, value.messages_truncated);
    tools(&mut lines, &value.tools);
    terminals(&mut lines, &value.terminals);
    presentation(&mut lines, &value.presentation);
    for child in &value.children {
        heading(
            &mut lines,
            &format!(
                "Child: {} · {}",
                child.title.as_deref().unwrap_or(&child.session_id),
                foreground(child.foreground)
            ),
        );
        if let Some(parent) = &child.parent_session_id {
            text(&mut lines, &format!("Parent child: {parent}"));
        }
        background(&mut lines, child.background.as_deref());
        messages(&mut lines, &child.messages, child.messages_truncated);
        tools(&mut lines, &child.tools);
        terminals(&mut lines, &child.terminals);
        presentation(&mut lines, &child.presentation);
    }
    lines
        .into_iter()
        .flat_map(|line| crate::utils::wrap_line_visual(line, width))
        .collect()
}
impl TuiApp {
    pub(crate) fn toggle_session_activity_details(&mut self) {
        if self.session_activity.details.is_some() {
            self.session_activity.details = None;
            return;
        }
        if self.pending_user_action.is_some()
            || self.session_activity.picker.is_some()
            || self.model_picker.is_some()
            || self.permission_picker.is_some()
            || self.session_picker.is_some()
        {
            return;
        }
        if !self
            .session_activity
            .latest
            .as_ref()
            .is_some_and(|snapshot| {
                self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
            })
        {
            self.show_status_hint(
                "Agent activity details are not available yet.",
                Duration::from_secs(3),
            );
            return;
        }
        self.session_activity.details = Some(ActivityDetailsState::default());
        self.show_command_autocomplete = false;
        self.show_skill_autocomplete = false;
    }
    pub(crate) fn scroll_session_activity_details(&mut self, action: ActivityDetailsScroll) {
        if let Some(state) = self.session_activity.details.as_mut() {
            state.scroll = match action {
                ActivityDetailsScroll::LineUp => state.scroll.saturating_sub(1),
                ActivityDetailsScroll::LineDown => state.scroll.saturating_add(1),
                ActivityDetailsScroll::PageUp => state.scroll.saturating_sub(12),
                ActivityDetailsScroll::PageDown => state.scroll.saturating_add(12),
                ActivityDetailsScroll::Start => 0,
                ActivityDetailsScroll::End => usize::MAX,
            };
        }
    }
    pub(crate) fn render_session_activity_details(
        &mut self,
        frame: &mut impl RenderFrame,
        area: Rect,
    ) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Agent activity details · read only ");
        let inner = block.inner(area);
        let lines = self
            .session_activity
            .latest
            .as_ref()
            .filter(|snapshot| {
                self.session_id.as_deref() == Some(snapshot.cursor.session_id.as_str())
            })
            .map_or_else(
                || vec![Line::from("No activity snapshot is available.")],
                |snapshot| {
                    detail_lines(
                        snapshot,
                        self.session_activity.observation_error(),
                        usize::from(inner.width),
                    )
                },
            );
        let height = usize::from(inner.height.saturating_sub(1));
        let total = lines.len();
        let Some(state) = self.session_activity.details.as_mut() else {
            return;
        };
        state.scroll = state.scroll.min(total.saturating_sub(height));
        let start = state.scroll;
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(
                lines
                    .into_iter()
                    .skip(start)
                    .take(height)
                    .collect::<Vec<_>>(),
            ),
            Rect::new(inner.x, inner.y, inner.width, height as u16),
        );
        frame.render_widget(
            Paragraph::new(format!(
                "PgUp/PgDn scroll · ↑/↓ line · Esc close · {}–{} / {total}",
                start + 1,
                (start + height).min(total)
            )),
            Rect::new(
                inner.x,
                inner.y.saturating_add(height as u16),
                inner.width,
                inner.height.min(1),
            ),
        );
    }
}

#[cfg(test)]
#[path = "session_activity_details_tests.rs"]
mod tests;

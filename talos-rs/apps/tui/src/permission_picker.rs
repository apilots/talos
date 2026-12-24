use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};
use talos_sdk::UserPermissionMode;

use crate::{
    picker::{centered_popup_rect, move_selection},
    render::frame::RenderFrame,
};

const OPTIONS: [(Option<UserPermissionMode>, &str); 4] = [
    (None, ""),
    (
        Some(UserPermissionMode::AskForApproval),
        "Ask when an action needs additional permissions",
    ),
    (
        Some(UserPermissionMode::ApproveForMe),
        "Run safe actions and ask before risky commands",
    ),
    (
        Some(UserPermissionMode::FullAccess),
        "Run without sandbox restrictions",
    ),
];

/// Owns transient `/permissions` selection and FullAccess confirmation state.
#[derive(Debug, Clone)]
pub(crate) struct PermissionPickerState {
    current: Option<UserPermissionMode>,
    default: UserPermissionMode,
    selected: usize,
    confirming_full_access: bool,
}

#[cfg(test)]
#[path = "permission_picker_tests.rs"]
mod tests;

impl PermissionPickerState {
    pub(crate) fn new(current: Option<UserPermissionMode>, default: UserPermissionMode) -> Self {
        let selected = OPTIONS
            .iter()
            .position(|(mode, _)| *mode == current)
            .unwrap_or_default();
        Self {
            current,
            default,
            selected,
            confirming_full_access: false,
        }
    }

    pub(crate) fn move_selection(&mut self, direction: i32) {
        self.confirming_full_access = false;
        self.selected = move_selection(self.selected, OPTIONS.len(), direction);
    }

    pub(crate) fn selected_mode(&self) -> Option<UserPermissionMode> {
        OPTIONS[self.selected].0
    }

    pub(crate) fn confirm(&mut self) -> bool {
        let mode = self.selected_mode();
        if mode != self.current
            && mode.unwrap_or(self.default) == UserPermissionMode::FullAccess
            && !self.confirming_full_access
        {
            self.confirming_full_access = true;
            return false;
        }
        true
    }

    pub(crate) fn render(&self, f: &mut impl RenderFrame, area: Rect) {
        let desired_height = if self.confirming_full_access { 11 } else { 9 };
        let popup = centered_popup_rect(area, 72, desired_height);
        f.render_widget(Clear, popup);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Choose what Talos is allowed to do ")
            .style(Style::default().bg(Color::Rgb(33, 38, 49)).fg(Color::White));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let items = OPTIONS
            .iter()
            .map(|&(mode, description)| {
                let label = mode.map_or("Runtime default", permission_mode_label);
                let current = if mode == self.current {
                    " (current)"
                } else {
                    ""
                };
                let description = if mode.is_none() {
                    permission_mode_label(self.default)
                } else {
                    description
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{label}{current}"),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!("  {description}")),
                ]))
            })
            .collect::<Vec<_>>();
        let mut state = ListState::default();
        state.select(Some(self.selected));
        let list_height = OPTIONS.len() as u16;
        f.render_stateful_widget(
            List::new(items)
                .highlight_symbol("› ")
                .highlight_style(Style::default().fg(Color::Cyan)),
            Rect::new(inner.x, inner.y, inner.width, list_height),
            &mut state,
        );
        let footer_y = inner.y.saturating_add(list_height + 1);
        let footer = if self.confirming_full_access {
            "Full access removes sandbox restrictions. Enter confirms. Esc cancels."
        } else {
            "↑/↓ select · Enter confirm · Esc close"
        };
        f.render_widget(
            Paragraph::new(footer).style(Style::default().fg(Color::Gray)),
            Rect::new(
                inner.x,
                footer_y,
                inner.width,
                inner.height.saturating_sub(list_height + 1),
            ),
        );
    }
}

pub(crate) fn permission_mode_label(mode: UserPermissionMode) -> &'static str {
    match mode {
        UserPermissionMode::AskForApproval => "Ask for approval",
        UserPermissionMode::ApproveForMe => "Approve for me",
        UserPermissionMode::FullAccess => "Full access",
    }
}

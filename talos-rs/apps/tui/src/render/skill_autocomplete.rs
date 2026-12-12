use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{ListItem, Paragraph},
};

use crate::{
    picker::{
        autocomplete_item_style, autocomplete_popup_rect, clear_and_fill_block, render_arrow_list,
        AUTOCOMPLETE_BG, SELECTED_FG,
    },
    render::frame::RenderFrame,
    TuiApp,
};

impl TuiApp {
    pub(crate) fn skill_autocomplete_panel_height(&self) -> u16 {
        if !self.show_skill_autocomplete {
            return 0;
        }
        self.skill_suggestions.len().clamp(1, 7) as u16 + 2
    }

    pub(crate) fn render_skill_autocomplete(&self, f: &mut impl RenderFrame, area: Rect) {
        let Some(popup_rect) = autocomplete_popup_rect(
            self.input_area,
            self.left_panel_area,
            area,
            self.skill_autocomplete_panel_height(),
        ) else {
            return;
        };

        let bg_style = Style::default().bg(AUTOCOMPLETE_BG);
        clear_and_fill_block(f, popup_rect, bg_style);

        let list_height = popup_rect.height.saturating_sub(2).max(1);
        let list_area = Rect::new(popup_rect.x, popup_rect.y, popup_rect.width, list_height);
        let footer_area = Rect::new(
            popup_rect.x,
            popup_rect
                .y
                .saturating_add(popup_rect.height.saturating_sub(1)),
            popup_rect.width,
            1,
        );

        let items: Vec<ListItem> = self
            .skill_suggestions
            .iter()
            .take(list_height as usize)
            .enumerate()
            .map(|(index, skill)| {
                let is_selected = index == self.skill_autocomplete_selected;
                let name_style = autocomplete_item_style(is_selected, Color::Rgb(242, 243, 245));
                let description_style =
                    autocomplete_item_style(is_selected, Color::Rgb(186, 186, 186));
                let source_style = if is_selected {
                    Style::default().fg(SELECTED_FG)
                } else {
                    Style::default().fg(Color::Rgb(170, 170, 170))
                };
                let name = fixed_width(&skill_display_name(&skill.name), 22);
                ListItem::new(vec![Line::from(vec![
                    Span::styled(name, name_style),
                    Span::styled(
                        format!("{} ", skill_scope_label(&skill.scope)),
                        source_style,
                    ),
                    Span::styled(&skill.description, description_style),
                ])])
            })
            .collect();

        let selected =
            (!self.skill_suggestions.is_empty()).then_some(self.skill_autocomplete_selected);
        render_arrow_list(f, list_area, items, selected, bg_style, bg_style);

        if popup_rect.height > 1 {
            let footer = Paragraph::new(Line::from(vec![
                Span::styled("Press ", Style::default().fg(Color::Rgb(242, 243, 245))),
                Span::styled("enter", Style::default().fg(Color::Rgb(186, 186, 186))),
                Span::styled(
                    " to insert or ",
                    Style::default().fg(Color::Rgb(242, 243, 245)),
                ),
                Span::styled("esc", Style::default().fg(Color::Rgb(186, 186, 186))),
                Span::styled(" to close", Style::default().fg(Color::Rgb(242, 243, 245))),
            ]))
            .style(bg_style);
            f.render_widget(footer, footer_area);
        }
    }
}

fn skill_display_name(name: &str) -> String {
    name.split(['-', '_', ':'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn skill_scope_label(scope: &talos_sdk::SkillScope) -> &'static str {
    match scope {
        talos_sdk::SkillScope::Project => "[Project]",
        talos_sdk::SkillScope::Plugin => "[Plugin]",
        talos_sdk::SkillScope::External => "[External]",
        talos_sdk::SkillScope::System => "[System]",
    }
}

fn fixed_width(value: &str, width: usize) -> String {
    let mut output = value.chars().take(width).collect::<String>();
    let count = output.chars().count();
    if count < width {
        output.push_str(&" ".repeat(width - count));
    }
    output
}

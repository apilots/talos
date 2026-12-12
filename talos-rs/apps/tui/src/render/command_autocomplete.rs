use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::ListItem,
};

use crate::{
    picker::{
        autocomplete_item_style, autocomplete_popup_rect, clear_and_fill_block, render_arrow_list,
        AUTOCOMPLETE_BG,
    },
    render::frame::RenderFrame,
    TuiApp,
};

impl TuiApp {
    pub(crate) fn command_autocomplete_panel_height(&self) -> u16 {
        if !self.show_command_autocomplete {
            return 0;
        }
        self.command_suggestions.len().clamp(1, 7) as u16
    }

    pub(crate) fn render_command_autocomplete(&self, f: &mut impl RenderFrame, area: Rect) {
        let Some(popup_rect) = autocomplete_popup_rect(
            self.input_area,
            self.left_panel_area,
            area,
            self.command_autocomplete_panel_height(),
        ) else {
            return;
        };

        let bg_style = Style::default().bg(AUTOCOMPLETE_BG);
        clear_and_fill_block(f, popup_rect, bg_style);

        let items = if self.command_suggestions.is_empty() {
            vec![ListItem::new(Line::from(vec![Span::styled(
                "No matching commands",
                Style::default().fg(Color::Rgb(150, 154, 165)),
            )]))]
        } else {
            self.command_suggestions
                .iter()
                .enumerate()
                .map(|(index, cmd)| {
                    let is_selected = index == self.command_autocomplete_selected;
                    let command_style =
                        autocomplete_item_style(is_selected, Color::Rgb(242, 243, 245));
                    let description_style =
                        autocomplete_item_style(is_selected, Color::Rgb(186, 186, 186));
                    ListItem::new(vec![Line::from(vec![
                        Span::styled(cmd.display_text.clone(), command_style),
                        Span::raw("  "),
                        Span::styled(cmd.description.clone(), description_style),
                    ])])
                })
                .collect()
        };

        let selected =
            (!self.command_suggestions.is_empty()).then_some(self.command_autocomplete_selected);
        render_arrow_list(f, popup_rect, items, selected, bg_style, bg_style);
    }
}

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Block, Clear, HighlightSpacing, List, ListItem, ListState},
};

use crate::render::frame::RenderFrame;

pub(crate) const AUTOCOMPLETE_BG: Color = Color::Rgb(40, 44, 58);
pub(crate) const SELECTED_FG: Color = Color::Rgb(134, 233, 255);

pub(crate) fn move_selection(current: usize, len: usize, direction: i32) -> usize {
    if len == 0 {
        return 0;
    }
    if direction < 0 {
        current.saturating_sub(1)
    } else {
        (current + 1).min(len - 1)
    }
}

pub(crate) fn autocomplete_item_style(is_selected: bool, normal_fg: Color) -> Style {
    if is_selected {
        Style::default()
            .fg(SELECTED_FG)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(normal_fg)
    }
}

pub(crate) fn modal_option_styles(bg_style: Style, selected: bool) -> (Style, Style) {
    let selected_style = bg_style.fg(SELECTED_FG).add_modifier(Modifier::BOLD);
    let label_style = if selected {
        selected_style
    } else {
        bg_style.fg(Color::Rgb(242, 243, 245))
    };
    let desc_style = if selected {
        selected_style
    } else {
        bg_style.fg(Color::Rgb(178, 180, 188))
    };
    (label_style, desc_style)
}

pub(crate) fn centered_popup_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let width = area.width.min(max_width);
    let height = height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub(crate) fn autocomplete_popup_rect(
    input_area: Option<Rect>,
    left_panel_area: Option<Rect>,
    fallback_area: Rect,
    popup_height: u16,
) -> Option<Rect> {
    let input_area = input_area?;
    let popup_area = left_panel_area.unwrap_or(fallback_area);
    if popup_height == 0 || input_area.width == 0 {
        return None;
    }

    let max_width = popup_area.width.saturating_sub(2).max(1);
    let popup_width = input_area.width.min(max_width);
    let popup_x = input_area.x;
    let popup_y = input_area.y.saturating_add(input_area.height);
    let available_height = popup_area
        .y
        .saturating_add(popup_area.height)
        .saturating_sub(popup_y);
    let popup_rect = Rect::new(
        popup_x,
        popup_y,
        popup_width,
        popup_height.min(available_height),
    );
    (popup_rect.width > 0 && popup_rect.height > 0).then_some(popup_rect)
}

pub(crate) fn clear_and_fill_block(f: &mut impl RenderFrame, rect: Rect, bg_style: Style) {
    f.render_widget(Clear, rect);
    f.render_widget(Block::default().style(bg_style), rect);
}

pub(crate) fn render_arrow_list(
    f: &mut impl RenderFrame,
    area: Rect,
    items: Vec<ListItem<'_>>,
    selected: Option<usize>,
    list_style: Style,
    highlight_style: Style,
) {
    let mut list_state = ListState::default();
    list_state.select(selected);
    let list = List::new(items)
        .style(list_style)
        .highlight_style(highlight_style)
        .highlight_symbol("› ")
        .highlight_spacing(HighlightSpacing::Always);
    f.render_stateful_widget(list, area, &mut list_state);
}

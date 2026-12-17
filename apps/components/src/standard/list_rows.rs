//! Shared action rows, collection rows, selection and focus styling.

use crate::content_button;
use crate::tokens::selected_surface;
use gpui::prelude::*;
use gpui::{AnyElement, Div, ElementId, IntoElement, Pixels, Window, div, px, relative, rems};
use gpui_component::Sizable;
use gpui_component::Size as ComponentSize;
use gpui_component::alert::Alert;
use gpui_component::menu::{choice_row, choice_row_checkmark};

use crate::{BrowserTheme, Button, ContentLayout, SPACE_MD, SPACE_SM, SPACE_XS, TEXT_SM, absolute_full_size, row, settings_control_size_rem, supporting_text};

pub fn action_row() -> Div {
    row(SPACE_SM).flex_wrap()
}

/// Compact feedback keeps forms and their validation messages on one scale.
pub fn compact_alert(alert: Alert) -> Alert {
    alert.with_size(ComponentSize::Small)
}

/// Shared row geometry; existing buttons, tree entries and cards retain their own interaction host.
pub fn item_row<T: Styled>(item: T, theme: BrowserTheme) -> T {
    item.w_full().min_w_0().relative().row(SPACE_SM).flex_row().min_h(rems(settings_control_size_rem())).py(px(SPACE_SM)).px(px(SPACE_MD)).border_b_1().border_color(theme.rule).text_size(rems(TEXT_SM))
}

/// Collection selection shares the chosen-option palette.
pub fn selected_item<T: Styled + InteractiveElement>(item: T, selected: bool, theme: BrowserTheme) -> T {
    let (background, hover) = theme.item_colors(selected);
    let item = item.bg(background);
    let item = if selected { selected_surface(item, theme) } else { item };
    item.hover(move |style| style.bg(hover))
}

/// A row's title and supporting content share a shrinking text column.
pub fn item_text(title: impl IntoElement, supporting: Option<AnyElement>, theme: BrowserTheme) -> Div {
    div().flex_1().min_w_0()
        .column(SPACE_XS)
        .child(div().w_full().min_w_0().whitespace_normal().line_clamp(3).text_ellipsis().line_height(gpui::relative(1.35)).child(title))
        .children(supporting.map(|text| supporting_text(text, theme)))
}

/// Keyboard focus stays visible over both quiet surfaces and chosen-option fills.
pub fn focus_ring(on_accent: bool, theme: BrowserTheme) -> Div {
    absolute_full_size().border_2().border_color(if on_accent { theme.accent_text } else { theme.accent })
}

const CHOICE_ROW_LINE_HEIGHT_EM: f32 = 1.25;

/// One-line picker height, including shared padding and the bottom rule.
/// Multi-line rows grow naturally; fixed-height popup estimates use this minimum.
pub fn choice_row_height(window: &Window) -> Pixels {
    (window.rem_size() * TEXT_SM * CHOICE_ROW_LINE_HEIGHT_EM + px(2.0 * SPACE_SM + 1.0)).max(rems(settings_control_size_rem()).to_pixels(window.rem_size()))
}

/// Shared value-picker row with one selection and 8px vertical, 16px horizontal padding.
pub fn choice_row_button(id: impl Into<ElementId>, label: impl IntoElement, selected: bool, theme: BrowserTheme) -> Button {
    let colors = theme.into();
    let row = item_row(choice_row(selected, false, false, colors), theme)
        .line_height(relative(CHOICE_ROW_LINE_HEIGHT_EM))
        .flex_none()
        .justify_between()
        .child(div().flex_1().min_w_0().whitespace_normal().child(label))
        .when(selected, |row| row.child(choice_row_checkmark(colors)));
    content_button(id).aria_selected(selected).w_full().h_auto().p_0().child(crate::settings_choice_surface(row, selected, theme))
}

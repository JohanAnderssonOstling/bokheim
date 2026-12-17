use gpui::prelude::*;
use gpui::{Div, ElementId, div, px, relative, rems};
use gpui_component::{Icon, IconName};
use ui_text::text;

use crate::{BrowserTheme, Button, SPACE_XXS};
use super::{modal_overlay_layer, modal_surface};

/// The shared full-window layer for a bottom sheet: like `modal_overlay`, but
/// the surface it wraps sits flush against the bottom edge instead of
/// floating centered. The caller supplies the scrim and surface, same as
/// `modal_overlay`, so it keeps its own identity and dismissal behavior.
pub fn bottom_sheet_overlay() -> Div {
    modal_overlay_layer().flex().flex_col().justify_end()
}

/// The sheet's own surface: full width, with capped height.
pub fn bottom_sheet_surface(theme: BrowserTheme) -> Div {
    modal_surface(theme).w_full().flex().flex_col().max_h(relative(0.8))
}

/// A muted close glyph, centered in a touch target on a phone. Sheets and
/// dialogs share it; its tooltip names the Escape shortcut that also closes them.
pub fn dialog_close_button(id: impl Into<ElementId>, theme: BrowserTheme) -> Button {
    let tooltip = crate::shortcut_tooltip(text!(common::close), "escape");
    crate::icon_button(id, tooltip, Icon::new(IconName::Close).size(rems(1.0))).aria_label(text!(common::close)).text_color(theme.text_muted)
}

pub fn bottom_sheet_divider(theme: BrowserTheme) -> Div {
    div().flex_none().h(px(1.0)).my(px(SPACE_XXS)).bg(theme.rule)
}

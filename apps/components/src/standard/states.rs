//! Shared loading, empty and inline feedback layouts.

use gpui::prelude::*;
use gpui::{Div, SharedString, div, px, rems};

use crate::{BrowserTheme, ContentLayout, SPACE_SM, SPACE_XS, TEXT_SM, TITLE_MD};

/// Empty states share centering; loading also covers the previous contents.
pub fn browser_state_overlay(note: impl IntoElement, loading: bool, theme: BrowserTheme) -> Div {
    crate::absolute_full_size().centered().when(loading, |overlay| overlay.bg(theme.page_bg)).child(note)
}

/// Centred, quiet status text for a section that is still loading.
///
/// Deliberately plainer than [`browser_actionable_empty`]: a page that is
/// waiting has nothing for the reader to act on, and an empty-state heading
/// would assert something not yet known to be true.
pub fn browser_loading_message(text: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    browser_empty_state().centered().text_size(rems(TEXT_SM)).text_color(theme.text_muted).child(text.into())
}

/// A one-line muted note standing in for content: "no matching titles",
/// "searching the library…". Quieter than [`browser_actionable_empty`], which
/// asserts a heading and offers an action.
pub fn browser_inline_note(text: impl Into<SharedString>, theme: BrowserTheme) -> gpui_component::label::Label {
    gpui_component::label::Label::new(text.into()).w_full().px(px(SPACE_SM)).py(px(SPACE_XS)).text_color(theme.text_muted)
}

fn browser_empty_state() -> Div {
    div().w_full().min_h(px(240.0)).text_center()
}

/// Centred empty state with actions but no explanatory subheader.
pub fn browser_actionable_empty(title: impl Into<SharedString>, actions: impl IntoElement, theme: BrowserTheme) -> Div {
    browser_empty_state()
        .column(SPACE_SM)
        .centered()
        .child(div().when_some(theme.display_font_family(), |text, family| text.font_family(family)).text_size(rems(TITLE_MD)).child(title.into()))
        .child(div().mt(px(SPACE_XS)).child(actions))
}


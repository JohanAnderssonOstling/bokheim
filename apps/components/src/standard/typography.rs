//! Shared text, captions and section headings.

use gpui::prelude::*;
use gpui::{Div, IntoElement, SharedString, div, rems};

use crate::{BrowserTheme, SPACE_XS, TEXT_LG, TEXT_XS, TITLE_MD, column};

/// One line of text that ellipsizes rather than wrapping or widening its row.
pub fn single_line(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}


pub fn muted_line(text: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    single_line(text).text_color(theme.text_muted)
}

/// Small muted supporting content. Wrapping follows the surrounding layout;
/// callers that need one truncated line use [`caption_line`].
pub fn supporting_text(text: impl IntoElement, theme: BrowserTheme) -> Div {
    div().text_size(rems(TEXT_XS)).text_color(theme.text_muted).child(text)
}

/// A small muted line: a chapter title, a time readout.
pub fn caption_line(text: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    let text: SharedString = text.into();
    supporting_text(text, theme).min_w_0().truncate()
}

/// Small-caps labels shared by settings sections, controls, and table headings.
pub(crate) fn settings_legend(label: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    supporting_text(label.into(), theme).font_features(crate::small_caps())
}

pub fn section_title(text: impl IntoElement) -> Div {
    div().min_w_0().text_size(rems(TEXT_LG)).child(text)
}

pub fn section_header(title: impl Into<SharedString>, detail: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    let detail = detail.into();
    // A title and its detail line are one unit, but 2px put the detail into the
    // title's descenders. `SPACE_XS` still binds them and clears the type.
    let mut header = column(SPACE_XS).child(div().text_size(rems(TITLE_MD)).child(title.into()));
    if !detail.is_empty() {
        header = header.child(supporting_text(detail, theme));
    }
    header
}


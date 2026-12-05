//! Attach comic rendering to the shared reader shell.

use crate::settings::ReaderSettings;
use crate::shell::chrome::fixed_page_margins;
use crate::shell::layout::DocumentFrame;
use crate::shell::reader::{Document, ReaderView};
use gpui::prelude::*;
use gpui::{Context, Window};
use ui_components as components;
use ui_text::text;

impl ReaderView {
    pub(crate) fn comic_render_document(&self, sidebar_visible: bool, window: &Window, cx: &Context<Self>) -> DocumentFrame {
        let Document::Comic(comic) = &self.document else { unreachable!("comic rendering requires a comic document") };
        let document = comic.read(cx);
        let count = document.reader.pages.len();
        let preferences = ReaderSettings::preferences(cx);
        let (horizontal_margin, vertical_margin) = fixed_page_margins(preferences.synchronized.comic_horizontal_margin_px(), preferences.synchronized.comic_vertical_margin_px(), sidebar_visible, window, cx);
        DocumentFrame::for_pages(
            components::reader_document_body().id("comic-reader-document-surface").px(horizontal_margin).py(vertical_margin).bg(gpui::rgb(0x242424)).child(comic.clone()),
            format!(text!(reader::page_of_count), document.current_page() + 1, count = count),
            Some(document.visible_page_range()),
            count,
        )
    }
}

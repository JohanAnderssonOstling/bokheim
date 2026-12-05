//! Shared sidebar query fields. Each panel retains its own input entity;
//! search execution and filter subscriptions belong to their respective owner.

use crate::settings::SidebarTab;
use gpui::prelude::*;
use gpui::{App, Div, Entity, FontWeight, Window};
use gpui_component::input::{Input, InputState};
use ui_components as components;
use ui_text::text;

impl SidebarTab {
    pub(crate) fn query_input(self, window: &mut Window, cx: &mut App) -> Entity<InputState> {
        cx.new(|cx| {
            let input = InputState::new(window, cx);
            match self {
                Self::Search => input,
                Self::Contents => input.placeholder(text!(reader::filter_contents)),
                Self::Notes => input.placeholder(text!(reader::filter_annotations)),
                Self::Bookmarks => input.placeholder(text!(reader::filter_bookmarks)),
                Self::Settings | Self::Description => unreachable!("This panel has no query field"),
            }
        })
    }

    pub(crate) fn render_query(self, input: &Entity<InputState>, theme: components::BrowserTheme) -> Div {
        let selector = match self {
            Self::Search => "reader-search-query",
            Self::Contents => "reader-toc-filter",
            Self::Notes => "reader-annotation-filter",
            Self::Bookmarks => "reader-bookmark-filter",
            Self::Settings | Self::Description => unreachable!("This panel has no query field"),
        };
        let field = Input::new(input).appearance(false).cleanable(self != Self::Search).size_full().when(self == Self::Search, |field| field.font_weight(FontWeight::NORMAL));
        let query = components::reader_search_box(theme).debug_selector(move || selector.into()).when(self == Self::Search, |query| query.key_context("ReaderSearch")).child(field);
        components::reader_search_bar(theme).when(self == Self::Search, |bar| bar.debug_selector(|| "reader-search-row".into())).child(query)
    }
}

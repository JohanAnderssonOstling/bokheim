//! Search controls shared by every reader surface.

use super::chapter_groups::SidebarRow;
use super::sidebar_list;
use crate::settings::SidebarTab;
use crate::shell::reader::ReaderView;
use crate::shell::sidebar;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, Focusable, FontWeight, HighlightStyle, KeyDownEvent, Stateful, StyledText, Window, div, px};
use gpui_component::{Disableable, IconName};
use html::search::TextPatternMatcher;
use html::text::TextSearchOptions;
use skrift_column_paginator::SearchOptions;
use std::ops::Range;
use ui_components as components;
use ui_text::text;

impl ReaderView {
    pub(crate) fn render_search_panel(&self, theme: components::BrowserTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = &self.search.input;
        window.use_keyed_state(("reader-search-focus", input.entity_id()), cx, |window, cx| input.read(cx).focus_handle(cx).focus(window, cx));
        let rows = sidebar_list::panel("reader-search-results", &cx.entity(), &self.search.state.list, theme, render_result);
        sidebar::filtered_panel(SidebarTab::Search.render_query(input, theme).into_any_element(), rows)
            .id("reader-search-panel")
            .on_key_down(cx.listener(|reader, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.control || key.modifiers.alt || key.modifiers.platform || !matches!(key.key.as_str(), "up" | "down") {
                    return;
                }
                reader.search_navigate(if key.key == "up" { -1 } else { 1 }, cx);
                reader.search.input.read(cx).focus_handle(cx).focus(window, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    /// Match count and navigation sit in the panel header, before its close button.
    pub(crate) fn render_search_header(&self, theme: components::BrowserTheme, cx: &Context<Self>) -> AnyElement {
        let (current, total) = self.search_position();
        div()
            .min_w_0()
            .flex_none()
            .debug_selector(|| "reader-search-controls".into())
            .flex()
            .items_center()
            .gap(px(components::SPACE_XXS))
            .child(components::reader_match_count(format!(text!(reader::of), current = current, total = total), theme))
            .child(
                components::icon_button("reader-search-previous", text!(reader::previous_match), IconName::ChevronLeft)
                    .disabled(total == 0)
                    .tooltip(components::shortcut_tooltip_with_alternatives(text!(reader::previous_match), &["shift-enter", "up"]))
                    .on_click(cx.listener(|reader, _, _, cx| reader.search_navigate(-1, cx))),
            )
            .child(
                components::icon_button("reader-search-next", text!(reader::next_match), IconName::ChevronRight)
                    .disabled(total == 0)
                    .tooltip(components::shortcut_tooltip_with_alternatives(text!(reader::next_match), &["enter", "down"]))
                    .on_click(cx.listener(|reader, _, _, cx| reader.search_navigate(1, cx))),
            )
            .into_any_element()
    }
}

fn render_result(reader: &ReaderView, row: usize, target: &Entity<ReaderView>, theme: components::BrowserTheme, window: &mut Window, cx: &App) -> AnyElement {
    match reader.search.state.rows.get(row) {
        Some(SidebarRow::Branch(branch)) => branch.render(target, ("reader-search-branch", "reader-search-disclosure"), theme, window, |reader, id, expanded, cx| {
            reader.search.set_expanded(id, expanded);
            cx.notify();
        }),
        Some(SidebarRow::SearchMatch { index, depth }) => {
            let index = *index;
            let Some((excerpt, query, options)) = reader.search_excerpt(index, cx) else { return div().into_any_element() };
            let generation = reader.search.generation;
            let selected = reader.search.current == Some(index);
            result_row(index, *depth, excerpt, query, options, selected, theme)
                .on_click(window.listener_for(target, move |reader, _, window, cx| {
                    if !reader.search.contains(generation, index) {
                        return;
                    }
                    reader.open_search_result(index, cx);
                    if components::uses_mobile_reader_controls(window) {
                        reader.hide_sidebar(window, cx);
                    } else {
                        reader.search.input.read(cx).focus_handle(cx).focus(window, cx);
                    }
                }))
                .into_any_element()
        }
        _ => div().into_any_element(),
    }
}

pub(crate) fn result_row(index: usize, depth: usize, excerpt: String, query: &str, options: SearchOptions, selected: bool, theme: components::BrowserTheme) -> Stateful<Div> {
    let excerpt = highlighted_text(excerpt, query, options);
    components::reader_state_card(("reader-search-hit", index), selected, theme)
        .debug_selector(move || format!("reader-search-hit-{index}"))
        .pl(px(16.0 + components::CONTENTS_ROW_INDENT * depth.min(3) as f32))
        .flex_none()
        .cursor_pointer()
        .child(components::item_text(excerpt, None, theme))
}

pub(crate) fn highlighted_text(text: String, query: &str, options: SearchOptions) -> StyledText {
    if query.is_empty() {
        return StyledText::new(text);
    }
    let highlights = match_ranges(&text, query, options).into_iter().map(|range| (range, HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() }));
    StyledText::new(text).with_highlights(highlights)
}

/// Keep byte offsets into the original excerpt when folding case or accents.
fn match_ranges(excerpt: &str, query: &str, options: SearchOptions) -> Vec<Range<usize>> {
    let options = TextSearchOptions { match_case: options.match_case, match_diacritics: options.match_diacritics, whole_word: options.whole_word };
    let Ok(matcher) = TextPatternMatcher::new([query], options) else { return Vec::new() };
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for found in matcher.find_matches(excerpt) {
        let range = found.byte_range;
        if let Some(previous) = ranges.last_mut().filter(|previous| previous.end >= range.start) {
            previous.end = previous.end.max(range.end);
        } else {
            ranges.push(range);
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_matches_preserve_unicode_byte_offsets_and_merge_overlaps() {
        let options = SearchOptions::default();
        let excerpt = "Élan CAFÉ cafe";
        let ranges = match_ranges(excerpt, "cafe", options);
        assert_eq!(ranges.iter().map(|range| &excerpt[range.clone()]).collect::<Vec<_>>(), ["CAFÉ", "cafe"]);
        assert_eq!(match_ranges("banana", "ana", options), [1..6]);
        assert!(match_ranges(excerpt, "", options).is_empty());
        assert!(match_ranges(excerpt, "a longer query than the excerpt", options).is_empty());
    }

    #[test]
    fn excerpt_matches_respect_search_options() {
        let options = SearchOptions::default();
        assert_eq!(match_ranges("CAFÉ cafe cafeteria", "cafe", SearchOptions { whole_word: true, ..options }), [0..5, 6..10]);
        assert_eq!(match_ranges("CAFÉ cafe", "cafe", SearchOptions { match_diacritics: true, ..options }), [6..10]);
        assert_eq!(match_ranges("CAFE cafe", "cafe", SearchOptions { match_case: true, ..options }), [5..9]);
    }
}

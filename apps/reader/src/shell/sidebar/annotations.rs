//! Annotation and bookmark rows, selection, and cards shared by the readers.

use super::model::SidebarRow;
use super::search::highlighted_text;
use crate::shell::reader::ReaderView;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Window};
use gpui_component::menu::{ContextMenuExt, DropdownMenu, PopupMenu};
use gpui_component::{Disableable, IconName};
use library_backend::Annotation;
use skrift_column_paginator::SearchOptions;
use ui_components as components;
use ui_text::text;

impl SidebarRow {
    pub(crate) fn card(index: usize, depth: usize, annotation: &Annotation) -> Self {
        Self::Card { index, depth, id: annotation.id.clone().into(), modified_at: annotation.modified_at }
    }
}

/// Match the shared normalized query against annotation text and notes.
pub(crate) fn annotation_matches(annotation: &Annotation, query: &str) -> bool {
    query.is_empty() || (!annotation.is_bookmark() && book_model::normalized_substring_match(&annotation.exact_text, query)) || book_model::normalized_substring_match(annotation.bookmark_name().unwrap_or(&annotation.note), query)
}

/// Notes and bookmarks share activation and actions; their content and rename policy differ.
pub(crate) fn reader_annotation_card(target: &Entity<ReaderView>, index: usize, annotation: &Annotation, selected: bool, query: &str, theme: components::BrowserTheme) -> AnyElement {
    let bookmark = annotation.is_bookmark();
    let prefix = if bookmark { "reader-bookmark" } else { "reader-annotation" };
    let card_id = if bookmark { "reader-bookmark" } else { "reader-state-annotation" };
    let deletable = bookmark || !annotation.is_external_pdf_annotation();
    let menu_target = target.clone();
    let menu_id = annotation.id.clone();
    let menu = move |menu: PopupMenu, window: &mut Window, _: &mut Context<PopupMenu>| {
        let copy_id = menu_id.clone();
        menu.item(components::menu_item(text!(reader::copy_link), window.listener_for(&menu_target, move |reader, _, _, cx| reader.copy_sidebar_annotation(&copy_id, cx))))
            .when(bookmark, |menu| {
                let id = menu_id.clone();
                menu.item(components::menu_item(text!(reader::rename_bookmark), window.listener_for(&menu_target, move |reader, _, window, cx| reader.select_sidebar_annotation(id.clone(), window, cx))))
            })
            .when(deletable, |menu| {
                let id = menu_id.clone();
                menu.item(components::menu_item(if bookmark { text!(reader::delete_bookmark) } else { text!(common::delete_annotation) }, window.listener_for(&menu_target, move |reader, _, _, cx| reader.delete_annotation(id.clone(), cx))))
            })
    };
    let actions = components::action_row()
        .id(("reader-annotation-action-row", index))
        .justify_end()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(components::icon_button(("reader-annotation-actions", index), text!(common::more), IconName::EllipsisVertical).debug_selector(move || format!("{prefix}-actions-{index}")).dropdown_menu(menu.clone()));
    let options = SearchOptions::default();
    let card = if bookmark { components::reader_bookmark_card((card_id, index), annotation.bookmark_name().unwrap_or_default().to_owned(), selected, theme) } else { components::reader_state_card((card_id, index), selected, theme) };
    card.debug_selector(move || format!("{prefix}-card-{index}"))
        .when(!bookmark, |card| {
            card.child(components::reader_annotation_color_bar(annotation.color))
                .when_some(annotation.recurring_scope(), |card, scope| card.child(components::supporting_text(format!(text!(reader::recurring), components::recurring_scope_label(scope)), theme)))
                .when(!annotation.exact_text.is_empty(), |card| card.child(components::reader_state_quote(highlighted_text(format!("“{}”", annotation.exact_text), query, options), theme)))
                .when(!annotation.note.is_empty(), |card| card.child(components::supporting_text(highlighted_text(annotation.note.clone(), query, options), theme).text_color(theme.text)))
        })
        .child(actions)
        .context_menu(menu)
        .into_any_element()
}

impl ReaderView {
    /// The header's icon-only action saves the current reading location.
    pub(crate) fn render_bookmark_button(&self, cx: &Context<Self>) -> AnyElement {
        components::icon_button("reader-create-bookmark", text!(reader::create_bookmark_at_current_location), IconName::Plus)
            .debug_selector(|| "reader-create-bookmark".into())
            .disabled(!self.toc.loaded)
            .on_click(cx.listener(|reader, _, window, cx| {
                cx.stop_propagation();
                reader.create_bookmark(window, cx);
            }))
            .into_any_element()
    }
}

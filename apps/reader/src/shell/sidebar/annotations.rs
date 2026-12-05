//! Annotation and bookmark rows, selection, and cards shared by the readers.

use super::chapter_groups::{ChapterState, SidebarRow};
use super::search::highlighted_text;
use super::sidebar_list;
use crate::settings::SidebarTab;
use crate::shell::reader::ReaderView;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable, Render, Subscription, WeakEntity, Window, div, px};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::ContextMenuExt;
use gpui_component::{Disableable, IconName};
use library_backend::Annotation;
use skrift_column_paginator::SearchOptions;
use ui_components as components;
use ui_text::text;

impl SidebarRow {
    pub(crate) fn card(index: usize, depth: usize, annotation: &Annotation) -> Self {
        Self::Card { index, depth, id: annotation.id.clone().into(), modified_at: annotation.modified_at }
    }

    pub(crate) fn annotation_id(&self) -> Option<&str> {
        match self {
            Self::Card { id, .. } => Some(id),
            _ => None,
        }
    }
}

// Notes and bookmarks retain independent filters and scroll state.
impl SidebarTab {
    pub(crate) fn annotation_empty_message(self, annotations: &[Annotation], query: &str) -> &'static str {
        match self {
            Self::Notes if annotations.is_empty() => text!(reader::no_notes_yet_select_text_then_choose_annotation_to_add_a_note),
            Self::Notes => text!(reader::no_annotations_match_your_filter),
            Self::Bookmarks if query.trim().is_empty() => text!(reader::no_bookmarks_yet),
            Self::Bookmarks => text!(reader::no_bookmarks_match_your_filter),
            _ => unreachable!("Only Notes and Bookmarks contain annotations"),
        }
    }
}

/// Owns one panel's input, visible rows, disclosure state, and subscriptions.
pub(crate) struct AnnotationPanel {
    owner: WeakEntity<ReaderView>,
    tab: SidebarTab,
    filter: Entity<InputState>,
    rows: ChapterState,
    _subscriptions: [Subscription; 2],
}

impl AnnotationPanel {
    pub(crate) fn new(tab: SidebarTab, window: &mut Window, cx: &mut Context<ReaderView>) -> Entity<Self> {
        let owner = cx.entity();
        cx.new(|cx| {
            let filter = tab.query_input(window, cx);
            let input_changes = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            let owner_changes = cx.observe(&owner, |_, _, cx| cx.notify());
            Self { owner: owner.downgrade(), tab, filter, rows: ChapterState::default(), _subscriptions: [input_changes, owner_changes] }
        })
    }
}

impl Render for AnnotationPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.use_keyed_state(("reader-annotation-focus", self.filter.entity_id()), cx, |window, cx| self.filter.read(cx).focus_handle(cx).focus(window, cx));
        let Some(owner) = self.owner.upgrade() else { return div().into_any_element() };
        let reader = owner.read(cx);
        let (annotations, selected) = reader.annotation_data(self.tab);
        let query = self.filter.read(cx).value();
        self.rows.replace(reader.annotation_groups(self.tab), annotations, &query, selected, self.tab.annotation_empty_message(annotations, &query));
        let theme = components::browser_theme(cx);
        let id = match self.tab {
            SidebarTab::Notes => "reader-annotation-list",
            SidebarTab::Bookmarks => "reader-bookmark-list",
            _ => unreachable!("Only Notes and Bookmarks contain annotations"),
        };
        let rows = sidebar_list::panel(id, &cx.entity(), &self.rows.list, theme, |panel, row, target, theme, window, cx| {
            let Some(owner) = panel.owner.upgrade() else { return div().into_any_element() };
            let (annotations, selected) = owner.read(cx).annotation_data(panel.tab);
            match panel.rows.rows.get(row) {
                Some(SidebarRow::Branch(branch)) => branch.render(target, ("reader-annotation-branch", "reader-annotation-disclosure"), theme, window, |panel, id, expanded, cx| {
                    panel.rows.set_expanded(id, expanded);
                    cx.notify();
                }),
                Some(SidebarRow::Heading(title)) => components::reader_annotation_group_heading(title.clone(), theme).into_any_element(),
                Some(SidebarRow::Empty(message)) => components::supporting_text(*message, theme).p(px(12.0)).into_any_element(),
                Some(SidebarRow::Card { index, depth, id, .. }) => {
                    let Some(annotation) = annotations.get(*index).filter(|annotation| annotation.id == id.as_str()) else { return div().into_any_element() };
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_none()
                        .pl(px(components::CONTENTS_ROW_INDENT * (*depth).min(3) as f32))
                        .child(reader_annotation_card(&owner, *index, annotation, selected == Some(annotation.id.as_str()), &panel.rows.filter, theme, window))
                        .into_any_element()
                }
                _ => div().into_any_element(),
            }
        });
        super::filtered_panel(self.tab.render_query(&self.filter, theme).into_any_element(), rows)
            .key_context("ReaderAnnotationPanel")
            .on_key_down(|event, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.control || key.modifiers.alt || key.modifiers.platform || !matches!(key.key.as_str(), "up" | "down") {
                    return;
                }
                let previous = window.focused(cx);
                if key.key == "up" {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                if !window.context_stack().iter().any(|context| context.contains("ReaderAnnotationPanel")) {
                    if let Some(previous) = previous {
                        previous.focus(window, cx);
                    }
                }
                cx.stop_propagation();
            })
            .into_any_element()
    }
}

/// Match the shared normalized query against annotation text and notes.
pub(crate) fn annotation_matches(annotation: &Annotation, query: &str) -> bool {
    query.is_empty() || (!annotation.is_bookmark() && book_model::normalized_substring_match(&annotation.exact_text, query)) || book_model::normalized_substring_match(annotation.bookmark_name().unwrap_or(&annotation.note), query)
}

/// Notes and bookmarks share activation and actions; their content and rename policy differ.
fn reader_annotation_card(target: &Entity<ReaderView>, index: usize, annotation: &Annotation, selected: bool, query: &str, theme: components::BrowserTheme, window: &Window) -> AnyElement {
    let bookmark = annotation.is_bookmark();
    let prefix = if bookmark { "reader-bookmark" } else { "reader-annotation" };
    let [card_id, copy_id, delete_id, actions_id] = if bookmark {
        ["reader-bookmark", "reader-bookmark-copy", "reader-bookmark-delete", "reader-bookmark-actions"]
    } else {
        ["reader-state-annotation", "reader-annotation-copy", "reader-state-annotation-delete", "reader-state-annotation-actions"]
    };
    let select_id = annotation.id.clone();
    let keyboard_id = annotation.id.clone();
    let copied_id = annotation.id.clone();
    let copy = components::action_button((copy_id, index), text!(reader::copy_link)).debug_selector(move || format!("{prefix}-copy-{index}")).on_click(window.listener_for(target, move |this, _, _, cx| {
        cx.stop_propagation();
        this.copy_sidebar_annotation(&copied_id, cx);
    }));
    let delete = (bookmark || !annotation.is_external_pdf_annotation()).then(|| {
        let deleted_id = annotation.id.clone();
        components::delete_icon_button((delete_id, index), if bookmark { text!(reader::delete_bookmark) } else { text!(common::delete_annotation) }).debug_selector(move || format!("{prefix}-delete-{index}")).on_click(window.listener_for(
            target,
            move |this, _, _, cx| {
                cx.stop_propagation();
                this.delete_annotation(deleted_id.clone(), cx);
            },
        ))
    });
    let actions = components::action_row()
        .id((actions_id, index))
        .when(bookmark, |row| row.flex_nowrap().flex_none())
        .when(!bookmark, |row| row.flex_wrap().justify_end())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(copy)
        .children(delete);
    let card = components::reader_state_card((card_id, index), selected, theme)
        .debug_selector(move || format!("{prefix}-card-{index}"))
        .focusable()
        .tab_stop(true)
        .on_click(window.listener_for(target, move |this, _, window, cx| this.activate_sidebar_annotation(&select_id, window, cx)))
        .on_key_down(window.listener_for(target, move |this, event: &gpui::KeyDownEvent, window, cx| {
            if event.keystroke.modifiers != gpui::Modifiers::default() {
                return;
            }
            match event.keystroke.key.as_str() {
                "enter" | "space" => this.activate_sidebar_annotation(&keyboard_id, window, cx),
                "f2" if bookmark => this.select_sidebar_annotation(keyboard_id.clone(), window, cx),
                "delete" | "backspace" if bookmark => this.delete_annotation(keyboard_id.clone(), cx),
                _ => return,
            }
            cx.stop_propagation();
        }));
    if bookmark {
        let menu_target = target.clone();
        let menu_id = annotation.id.clone();
        card.context_menu(move |menu, window, _| {
            let copy_id = menu_id.clone();
            let rename_id = menu_id.clone();
            let delete_id = menu_id.clone();
            menu.item(components::menu_item(text!(reader::copy_link), window.listener_for(&menu_target, move |this, _, _, cx| this.copy_sidebar_annotation(&copy_id, cx))))
                .item(components::menu_item(text!(reader::rename_bookmark), window.listener_for(&menu_target, move |this, _, window, cx| this.select_sidebar_annotation(rename_id.clone(), window, cx))))
                .item(components::menu_item(text!(reader::delete_bookmark), window.listener_for(&menu_target, move |this, _, _, cx| this.delete_annotation(delete_id.clone(), cx))))
        })
        .child(components::action_row().flex_nowrap().w_full().min_w_0().child(components::supporting_text(annotation.bookmark_name().unwrap_or_default().to_owned(), theme).text_color(theme.text).flex_1().min_w_0()).child(actions))
        .into_any_element()
    } else {
        let options = SearchOptions::default();
        card.child(components::reader_annotation_color_bar(annotation.color))
            .when_some(annotation.recurring_scope(), |card, scope| card.child(components::supporting_text(format!(text!(reader::recurring), components::recurring_scope_label(scope)), theme)))
            .when(!annotation.exact_text.is_empty(), |card| card.child(components::reader_state_quote(highlighted_text(format!("“{}”", annotation.exact_text), query, options), theme)))
            .when(!annotation.note.is_empty(), |card| card.child(components::supporting_text(highlighted_text(annotation.note.clone(), query, options), theme).text_color(theme.text)))
            .child(actions)
            .into_any_element()
    }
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

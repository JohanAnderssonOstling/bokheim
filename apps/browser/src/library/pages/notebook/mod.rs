//! Notebook controls and book rows over the shared browse-result loader.
use super::browse::{BrowseNavigator, Loaded};
use super::search::SearchField;
use super::with_retry_banner;
use crate::library::services::LibraryContext;
use crate::library::widgets::{BookCardView, Paginator, PaginatorAxis, PaginatorChild, PaginatorContent, PaginatorGroup, new_paginator};
use crate::navigation::LibraryRoute;
use gpui::prelude::*;
use gpui::{App, Context, Entity, FocusHandle, Focusable, Modifiers, Render, Window};
use gpui_component::Selectable;
use gpui_component::{
    IconName,
    input::InputState,
    menu::{DropdownMenu as _, PopupMenu},
};
use library_model::{BrowseEntry, BrowseLocation, CardKey, LibraryFileTypeFilter, NotebookQuery, NotebookSort};
use row::{ContentsExpired, NotebookRow};
use std::{collections::HashMap, mem::take, rc::Rc};
use ui_components as components;
use ui_text::text;

mod overlay;
mod row;

pub(crate) struct NotebookPage {
    content_search: bool,
    navigator: Entity<BrowseNavigator>,
    flow: Entity<Paginator>,
    rows: HashMap<CardKey, Entity<NotebookRow>>,
    annotation_editor: Option<overlay::EditorPopover>,
    search: SearchField,
    focus: FocusHandle,
}

impl NotebookPage {
    pub(crate) fn new(library: LibraryContext, cx: &mut Context<Self>) -> Self {
        Self::new_kind(library, false, cx)
    }
    pub(crate) fn text_search(library: LibraryContext, cx: &mut Context<Self>) -> Self {
        Self::new_kind(library, true, cx)
    }
    fn new_kind(library: LibraryContext, content_search: bool, cx: &mut Context<Self>) -> Self {
        let navigator = cx.new(|cx| BrowseNavigator::notebook(library.clone(), content_search, cx));
        cx.observe(&navigator, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&navigator, |page, _, loaded: &Loaded, cx| page.install(loaded.refresh, cx)).detach();
        let flow = cx.new(|_| new_paginator("notebook-books").flow_axis(PaginatorAxis::Vertical));
        Self { content_search, navigator, flow, rows: HashMap::new(), annotation_editor: None, search: SearchField::default(), focus: cx.focus_handle() }
    }

    pub(super) fn open_annotation_editor(&mut self, title: String, annotation: book_model::Annotation, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotation_editor.is_some() {
            self.focus.focus(window, cx);
            return;
        }
        let library = self.navigator.read(cx).library().clone();
        self.annotation_editor = Some(overlay::show(library, title, annotation, window, cx));
        cx.notify();
    }

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        self.search.input(if self.content_search { text!(browse::search_book_text) } else { text!(browse::search_notes) }, window, cx, |page, query, _, cx| {
            page.navigator.update(cx, |navigator, cx| navigator.search(query, cx));
        })
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        for row in self.rows.values() {
            row.update(cx, |row, cx| row.retry(cx));
        }
        self.navigator.update(cx, |navigator, cx| navigator.refresh(cx));
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.navigator.update(cx, |navigator, cx| {
            let mut query = navigator.notebook_query();
            match choice {
                Choice::Sort(sort) => query.sort = sort,
                Choice::Format(format) => match query.formats.iter().position(|value| *value == format) {
                    Some(index) => {
                        query.formats.remove(index);
                    }
                    None => query.formats.push(format),
                },
                Choice::Clear => query.formats.clear(),
            }
            navigator.set_notebook_query(query, cx);
        });
    }

    fn install(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if !refresh {
            self.rows.clear();
        }
        let mut contents = self.navigator.update(cx, |navigator, _| take(&mut navigator.listing.notebook));
        let navigator = self.navigator.read(cx);
        let Some(query) = navigator.listing.installed_query.as_ref() else { return };
        let sort = match query.location {
            BrowseLocation::Notebook(sort) | BrowseLocation::TextSearch(sort) => sort,
            _ => return,
        };
        let query = NotebookQuery { search: query.search.clone(), formats: query.file_types.clone(), sort };
        let revision = navigator.listing.result_revision.clone();
        let library = navigator.library().clone();
        let notebook = cx.weak_entity();
        let books = navigator.listing.items.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>();
        self.rows.retain(|key, _| books.iter().any(|book| book.key() == *key));
        let mut children = Vec::new();
        let mut rows = Vec::new();
        for book in books {
            let row = self.rows.entry(book.key()).or_insert_with(|| {
                let row = cx.new(|cx| NotebookRow::new(book.clone(), library.clone(), notebook.clone(), query.clone(), revision.clone(), self.content_search, cx));
                cx.observe(&row, |_, _, cx| cx.notify()).detach();
                cx.subscribe(&row, |page, _, expired: &ContentsExpired, cx| {
                    page.navigator.update(cx, |navigator, cx| {
                        if navigator.listing.result_revision == expired.0 {
                            navigator.invalidate(cx);
                        }
                    });
                })
                .detach();
                row
            });
            let initial = book.library_file().and_then(|id| contents.remove(&id));
            children.push(PaginatorChild::new().with_id(format!("notebook-book-{}", book.key())).with_own_cell());
            row.update(cx, |row, cx| row.set_book(book, initial, &revision, cx));
            rows.push(row.clone());
        }
        let group = PaginatorGroup::new(components::notebook_book_policy(), children);
        let rows = Rc::new(rows);
        let rendered = rows.clone();
        let content = PaginatorContent::new(move |index, _, _, _| rendered[index].clone().into_any_element()).on_retain(move |range, window, cx| {
            if let Some(window) = window {
                for index in range {
                    let book = rows[index].read(cx).book.clone();
                    BookCardView::prefetch_for_window(&book, window, cx);
                }
            }
        });
        self.flow.update(cx, |flow, cx| flow.install_groups([group], content, refresh, None, cx));
        cx.notify();
    }

    fn options_menu(menu: PopupMenu, page: Entity<Self>, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let query = page.read(cx).navigator.read(cx).notebook_query();
        let mut menu = menu.scrollable(true).dismiss_on_select(false).label(text!(browse::sort_by));
        for (label, choice, checked) in choices(&query, page.read(cx).content_search) {
            let page = page.clone();
            menu = menu.item(components::rebuilding_menu_item(label, checked, page, move |page, cx| page.choose(choice, cx), Self::options_menu, cx));
            if matches!(choice, Choice::Sort(NotebookSort::BookName)) {
                menu = menu.separator().label(text!(browse::format));
            }
        }
        menu
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Sort(NotebookSort),
    Format(LibraryFileTypeFilter),
    Clear,
}

fn choices(query: &NotebookQuery, content_search: bool) -> Vec<(&'static str, Choice, bool)> {
    vec![
        (if content_search { text!(browse::most_recently_added) } else { text!(browse::most_recent_annotations) }, Choice::Sort(NotebookSort::Recent), query.sort == NotebookSort::Recent),
        (text!(browse::book_name), Choice::Sort(NotebookSort::BookName), query.sort == NotebookSort::BookName),
        (text!(browse::books), Choice::Format(LibraryFileTypeFilter::Book), query.formats.contains(&LibraryFileTypeFilter::Book)),
        (text!(browse::pdf), Choice::Format(LibraryFileTypeFilter::Pdf), query.formats.contains(&LibraryFileTypeFilter::Pdf)),
        (text!(browse::clear_filters), Choice::Clear, false),
    ]
}

impl Focusable for NotebookPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NotebookPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.navigator.update(cx, |navigator, cx| navigator.refresh_if_needed(cx));
        let navigator = self.navigator.read(cx);
        let query = navigator.notebook_query();
        let loading = navigator.is_loading();
        let empty = navigator.listing.book_count() == 0;
        let error = navigator.error().cloned().or_else(|| navigator.listing.items.entries.iter().filter_map(BrowseEntry::book).find_map(|book| self.rows.get(&book.key())?.read(cx).error.clone()));
        let flow = self.flow.clone();
        let keyboard = flow.clone();
        let theme = components::browser_theme(cx);
        let input = self.search_input(window, cx);
        let compact = components::WindowWidthClass::for_window(window).is_compact();
        let trigger = components::icon_button("notebook-options", text!(browse::sort_filter), IconName::Settings2).selected(!query.formats.is_empty());
        let page = cx.entity();
        let options = trigger.dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, cx| Self::options_menu(menu.touch_friendly(compact || components::touch_ui()), page.clone(), cx));
        let heading = components::uses_mobile_navigation(window).then(|| crate::navigation::library_root_heading(if self.content_search { LibraryRoute::Search } else { LibraryRoute::Notebook }, theme));
        let topbar = components::topbar(theme).children(heading).child(components::browser_search_control(&input)).child(options);
        let body = components::full_size_column()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.modifiers == Modifiers::default() && matches!(event.keystroke.key.as_str(), "pageup" | "pagedown") {
                    keyboard.update(cx, |flow, cx| {
                        if event.keystroke.key == "pagedown" {
                            flow.next_with_axis(PaginatorAxis::Vertical, cx);
                        } else {
                            flow.previous_with_axis(PaginatorAxis::Vertical, cx);
                        }
                    });
                    cx.stop_propagation();
                }
            })
            .child(topbar)
            .child(components::notebook_listing().child(flow.clone()).when(!loading && error.is_none() && empty, |body| {
                let message = if self.content_search && query.search.trim().chars().take(3).count() < 3 {
                    text!(browse::search_minimum_characters)
                } else if self.content_search || !query.search.is_empty() || !query.formats.is_empty() {
                    text!(browse::no_matches)
                } else {
                    text!(browse::no_annotations_yet)
                };
                body.child(components::browser_state_overlay(components::supporting_text(message, theme), false, theme))
            }));
        let body = if let Some(editor) = &self.annotation_editor {
            body.child(annotation_editor::editor_overlay(&editor.view, None, window, cx))
        } else {
            body
        };
        with_retry_banner(body.into_any_element(), error, "notebook-retry", cx.listener(|page, _, _, cx| page.refresh(cx)))
    }
}

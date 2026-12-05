//! A book cover beside a paginator of annotations or text excerpts.
use super::super::pagination::missing_range;
use crate::library::services::LibraryContext;
use crate::library::widgets::{BookCardElement, BookCardInteraction, BookCardPresentation, BookCardView, Paginator, PaginatorAxis, PaginatorChild, PaginatorChildren, PaginatorContent, PaginatorGroup, new_paginator};
use book_model::Annotation;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, EventEmitter, Render, SharedString, Task, WeakEntity, Window};
use library_model::{BookCardRow, BookTextMatch, NotebookContents, NotebookQuery};
use std::{collections::BTreeMap, ops::Range, rc::Rc};
use ui_components as components;
use ui_text::text;

pub(super) struct ContentsExpired(pub(super) String);

pub(super) struct NotebookRow {
    library: LibraryContext,
    notebook: WeakEntity<super::NotebookPage>,
    query: NotebookQuery,
    revision: String,
    text: bool,
    pub(super) book: Entity<BookCardView>,
    cover: Entity<BookCardElement>,
    flow: Entity<Paginator>,
    items: BTreeMap<usize, Rc<NotebookResult>>,
    total: usize,
    request: Option<Task<()>>,
    pub(super) error: Option<SharedString>,
}

impl EventEmitter<ContentsExpired> for NotebookRow {}

impl NotebookRow {
    pub(super) fn new(row: BookCardRow, library: LibraryContext, notebook: WeakEntity<super::NotebookPage>, query: NotebookQuery, revision: String, text: bool, cx: &mut Context<Self>) -> Self {
        let book = BookCardView::create_in_grid(row, library.clone(), Rc::new(|_, _, _| {}), false, false, cx);
        let cover = BookCardView::presentation(book.clone(), BookCardPresentation::Grid, cx);
        let flow = cx.new(|_| new_paginator("notebook-annotations").flow_axis(PaginatorAxis::Horizontal).horizontal_only().next_page_preview(false));
        Self { library, notebook, query, revision, text, book, cover, flow, items: BTreeMap::new(), total: 1, request: None, error: None }
    }

    pub(super) fn set_book(&mut self, book: BookCardRow, contents: Option<NotebookContents>, revision: &str, cx: &mut Context<Self>) {
        self.book.update(cx, |card, cx| card.replace_row(book, cx));
        let changed = self.revision != revision;
        if changed {
            self.total = self.flow.read(cx).page_child_range().map_or(1, |range| range.start + 1);
            self.revision = revision.to_owned();
            self.request = None;
            self.error = None;
            self.items.clear();
        }
        if let Some(contents) = contents.filter(|_| changed || self.items.is_empty()) {
            self.append(contents, cx);
        } else if changed || self.items.is_empty() {
            self.install(cx);
        }
    }

    fn append(&mut self, contents: NotebookContents, cx: &mut Context<Self>) {
        match contents {
            NotebookContents::Annotations(page) => {
                let total = page.offset + page.annotations.len() + usize::from(page.has_more);
                self.total = if page.has_more { self.total.max(total) } else { total };
                self.items.extend((page.offset..).zip(page.annotations.into_iter().map(|note| Rc::new(NotebookResult::Annotation(note)))));
            }
            NotebookContents::Matches(page) => {
                self.total = page.total;
                self.items.extend((page.offset..).zip(page.matches.into_iter().map(|hit| Rc::new(NotebookResult::Match(hit)))));
            }
        }
        self.items.retain(|index, _| *index < self.total);
        self.install(cx);
    }

    pub(super) fn retry(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            self.install(cx);
        }
    }

    fn install(&self, cx: &mut Context<Self>) {
        let placeholder = PaginatorChild::new().with_own_cell();
        let children = self
            .items
            .iter()
            .map(|(&index, result)| {
                let id = match result.as_ref() {
                    NotebookResult::Annotation(note) => note.id.clone(),
                    NotebookResult::Match(_) => format!("book-text-match-{index}"),
                };
                (index, placeholder.clone().with_id(id))
            })
            .collect();
        let group = PaginatorGroup::from_slots(components::notebook_result_policy(), PaginatorChildren::sparse(self.total, placeholder, children));
        let items = self.items.clone();
        let book = self.book.read(cx).row().clone();
        let library = self.library.clone();
        let notebook = self.notebook.clone();
        let target = cx.weak_entity();
        let content = PaginatorContent::new(move |index, _, _, cx| match items.get(&index).map(Rc::as_ref) {
            Some(NotebookResult::Annotation(note)) => annotation(note, &book.title, notebook.clone(), cx),
            Some(NotebookResult::Match(hit)) => text_match(hit, index, &book, library.clone(), cx),
            None => components::notebook_result_placeholder(components::browser_theme(cx)).into_any_element(),
        })
        .on_retain(move |range, _, cx| {
            if !range.is_empty() {
                let _ = target.update(cx, |row, cx| row.load_range(range, cx));
            }
        });
        self.flow.update(cx, |flow, cx| flow.refresh_groups([group], content, cx));
    }

    fn load_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if self.request.is_some() || self.error.is_some() {
            return;
        }
        let Some(range) = missing_range(range, self.total, |index| self.items.contains_key(&index)) else { return };
        let Some(id) = self.book.read(cx).row().library_file() else { return };
        let (library, query, revision, text) = (self.library.clone(), self.query.clone(), self.revision.clone(), self.text);
        self.request = Some(cx.spawn(async move |row, cx| {
            let result = if text {
                library.backend().text_search_matches(query, revision, id, range.start, range.len()).await.map(|page| page.map(NotebookContents::Matches)).map_err(|error| components::user_facing_error(&error, text!(browse::could_not_load_this_page_please_try_again)))
            } else {
                library.backend().notebook_annotations(query, revision, id, range.start).await.map(|page| page.map(NotebookContents::Annotations)).map_err(|error| components::user_facing_error(&error, text!(browse::could_not_load_this_page_please_try_again)))
            };
            let _ = row.update(cx, |row, cx| {
                row.request = None;
                match result {
                    Ok(Some(contents)) => row.append(contents, cx),
                    Ok(None) => cx.emit(ContentsExpired(row.revision.clone())),
                    Err(message) => row.error = Some(message.into()),
                }
                cx.notify();
            });
        }));
    }
}

impl Render for NotebookRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = components::WindowWidthClass::for_window(window).is_compact();
        components::notebook_row(compact, BookCardView::present(self.cover.clone(), BookCardInteraction::default(), window, cx), self.flow.clone())
            .id(format!("notebook-book-{}", self.book.read(cx).key()))
            .debug_selector(|| "notebook-row-viewport".into())
    }
}

enum NotebookResult {
    Annotation(Annotation),
    Match(BookTextMatch),
}

fn annotation(note: &Annotation, title: &str, notebook: WeakEntity<super::NotebookPage>, cx: &mut App) -> AnyElement {
    let theme = components::browser_theme(cx);
    let title = title.to_owned();
    let open = note.clone();
    components::notebook_result_card(format!("notebook-annotation-{}", note.id), Some(note.color), theme)
        .debug_selector({
            let id = note.id.clone();
            move || format!("notebook-annotation-{id}")
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let _ = notebook.update(cx, |page, cx| page.open_annotation_editor(title.clone(), open.clone(), window, cx));
        })
        .when(!note.exact_text.is_empty(), |card| card.child(components::reader_state_quote(format!("“{}”", note.exact_text), theme)))
        .when(!note.note.is_empty(), |card| card.child(components::notebook_result_note(note.note.clone(), true, theme)))
        .into_any_element()
}

fn text_match(hit: &BookTextMatch, index: usize, book: &BookCardRow, library: LibraryContext, cx: &mut App) -> AnyElement {
    let theme = components::browser_theme(cx);
    let id = book.library_file();
    let title = book.title.clone();
    let target = hit.target.clone();
    let excerpt = components::notebook_excerpt(if hit.excerpt.is_empty() { text!(browse::preview_unavailable).to_owned() } else { hit.excerpt.clone() }, hit.excerpt_matches.iter().cloned());
    components::notebook_result_card(("book-text-match", index), None, theme)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let (Some(id), Some(target)) = (id, target.clone()) {
                library.open_book_at(id, title.clone(), Some(target), cx);
            }
        })
        .child(components::notebook_result_note(excerpt, false, theme))
        .into_any_element()
}

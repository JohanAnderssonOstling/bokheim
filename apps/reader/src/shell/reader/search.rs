//! Search scheduling, worker lifetime and result presentation shared by document readers.
use super::{Document, ReaderView};
use crate::settings::SidebarTab;
use crate::shell::sidebar::chapter_groups::{ChapterGroups, ChapterState, SidebarRow};
use crate::shell::sidebar::sidebar_list::reveal_row;
use async_channel::Receiver;
use gpui::{App, Context, Entity, Focusable, Task, Window};
use gpui_component::input::{InputEvent, InputState};
use pdf_reader_core::PdfSearchOptions;
use skrift_column_paginator::{BookSearchResults, BookSearchTarget, RendererCommand, SearchOptions, SearchScope, search_publication_with_cfi};
use std::time::Duration;
use ui_components::replace_list_rows;
use ui_text::text;

const MIN_SEARCH_CHARACTERS: usize = 3;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
// PDFium supports case-insensitive substring search, with accents distinguished.
const SEARCH_OPTIONS: SearchOptions = SearchOptions { match_case: false, whole_word: false, match_diacritics: true, scope: SearchScope::WholeBook };

pub(crate) struct SearchState {
    pub(crate) input: Entity<InputState>,
    pub(crate) query: Option<String>,
    pub(crate) matches: BookSearchResults,
    total: usize,
    pending: bool,
    pub(crate) current: Option<usize>,
    task: Option<Task<()>>,
    pub(crate) state: ChapterState,
    tree: ChapterGroups,
    pub(crate) generation: u64,
}

impl SearchState {
    fn new(window: &mut Window, cx: &mut App) -> Self {
        Self { input: SidebarTab::Search.query_input(window, cx), query: None, matches: Default::default(), total: 0, pending: false, current: None, task: None, state: Default::default(), tree: Default::default(), generation: 0 }
    }

    pub(crate) fn clear(&mut self) {
        self.task.take();
        self.matches.clear();
        self.total = 0;
        self.current = None;
        self.generation = self.generation.wrapping_add(1);
        self.state.clear();
        self.state.set_filter(self.query.as_deref().unwrap_or_default());
        self.tree = ChapterGroups::default();
    }

    pub(crate) fn contains(&self, generation: u64, index: usize) -> bool {
        self.generation == generation && index < self.total
    }

    /// Streaming appends preserve row identities and the current scroll anchor.
    pub(crate) fn regroup(&mut self, tree: ChapterGroups, total: usize) {
        self.total = total;
        self.tree = tree;
        self.current = self.current.and_then(|index| self.total.checked_sub(1).map(|last| index.min(last)));
        self.refresh_rows();
    }

    pub(crate) fn set_expanded(&mut self, id: usize, expanded: bool) {
        self.state.set_expanded(id, expanded);
        self.refresh_rows();
    }

    pub(crate) fn reveal_match(&mut self, index: usize) {
        self.state.reveal_selected(&self.tree, Some(&index.to_string()), Some(index));
        self.refresh_rows();
        if let Some(row) = self.state.rows.iter().position(|row| matches!(row, SidebarRow::SearchMatch { index: hit, .. } if *hit == index)) {
            reveal_row(&self.state.list, row);
        }
    }

    fn refresh_rows(&mut self) {
        let mut rows = Vec::new();
        self.state.append_branches(&self.tree.branches, 0, &mut rows, |index, depth| SidebarRow::SearchMatch { index, depth });
        rows.extend(self.tree.other.iter().map(|&index| SidebarRow::SearchMatch { index, depth: 0 }));
        replace_list_rows(std::slice::from_ref(&self.state.list), &mut self.state.rows, rows);
    }
    fn ready_query(&self) -> Option<&str> {
        self.query.as_deref().filter(|query| query.chars().filter(|character| !character.is_whitespace()).take(MIN_SEARCH_CHARACTERS).count() >= MIN_SEARCH_CHARACTERS)
    }
}

impl ReaderView {
    pub(super) fn create_search(document: &Document, window: &mut Window, cx: &mut Context<Self>) -> SearchState {
        let search = SearchState::new(window, cx);
        cx.subscribe_in(&search.input, window, |reader, input, event: &InputEvent, _, cx| match event {
            InputEvent::Change => reader.queue_search(input.read(cx).value().to_string(), cx),
            InputEvent::PressEnter { shift, .. } => reader.search_navigate(if *shift { -1 } else { 1 }, cx),
            _ => {}
        })
        .detach();
        if cfg!(feature = "kobo") && matches!(document, Document::Epub(_)) {
            search.input.update(cx, |input, cx| input.set_placeholder(text!(reader::search_current_chapter), window, cx));
        }
        search
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.available_tabs().contains(&SidebarTab::Search) {
            self.select_sidebar_tab(SidebarTab::Search, window, cx);
            self.search.input.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn search_options(&self) -> SearchOptions {
        // Keep Kobo HTML scanning bounded to its loaded document.
        let scope = if cfg!(feature = "kobo") && matches!(self.document, Document::Epub(_)) { SearchScope::CurrentDocument } else { SearchScope::WholeBook };
        SearchOptions { scope, ..SEARCH_OPTIONS }
    }

    /// Whole-book results arrive directly from our worker; only local scans report through the renderer.
    pub(crate) fn accepts_local_search_results(&self) -> bool {
        self.search_options().scope == SearchScope::CurrentDocument && !self.search.pending && self.search.ready_query().is_some()
    }

    /// Local occurrence indices expire when the displayed chapter changes.
    pub(crate) fn refresh_chapter_search(&mut self, cx: &mut Context<Self>) {
        if self.search_options().scope == SearchScope::CurrentDocument
            && let Some(query) = self.search.query.clone()
        {
            self.queue_search(query, cx);
        }
    }

    pub(crate) fn open_search(&mut self, cx: &mut Context<Self>) {
        if self.search.query.is_some() {
            return;
        }
        self.search.query = Some(String::new());
        if let Document::Epub(document) = &self.document {
            document.renderer.update(cx, |renderer, cx| renderer.apply(RendererCommand::ActivateSearch, cx));
        }
        self.queue_search(self.search.input.read(cx).value().to_string(), cx);
    }

    pub(crate) fn queue_search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(current) = self.search.query.as_mut() else { return };
        *current = query;
        self.search.pending = true;
        self.reset_search_results(cx);
        if self.search.ready_query().is_none() {
            self.search.pending = false;
            return;
        }
        let timer = cx.background_executor().timer(SEARCH_DEBOUNCE);
        self.search.task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |reader, cx| reader.apply_pending_search(cx));
        }));
    }

    pub(crate) fn apply_pending_search(&mut self, cx: &mut Context<Self>) -> bool {
        if !std::mem::take(&mut self.search.pending) {
            return false;
        }
        self.search.task.take();
        let query = self.search.ready_query().unwrap_or_default().to_owned();
        let options = self.search_options();
        match &self.document {
            Document::Epub(document) if options.scope == SearchScope::CurrentDocument => {
                document.renderer.update(cx, |renderer, cx| renderer.apply(RendererCommand::SetSearch { query, options }, cx));
            }
            Document::Epub(document) => {
                document.renderer.update(cx, |renderer, cx| renderer.apply(RendererCommand::SetSearchResults { query: query.clone(), options, results: Vec::new() }, cx));
                let book = document.book.clone();
                let (sender, batches) = async_channel::unbounded();
                let worker = cx.background_executor().spawn(async move {
                    let _ = search_publication_with_cfi(
                        book.provider.as_ref(),
                        book.document_uris(),
                        &book.cfi,
                        &query,
                        options,
                        || sender.is_closed(),
                        |batch| {
                            let _ = sender.try_send(batch.to_vec());
                        },
                    );
                });
                self.collect_search(batches, worker, |reader, results, _| reader.search.matches.append(results.into()), cx);
            }
            Document::Comic(_) => return false,
            Document::Pdf(document) => {
                let options = PdfSearchOptions::new().match_case(options.match_case).match_whole_word(options.whole_word);
                let (batches, worker) = document.update(cx, |pdf, cx| pdf.search_batches(query, options, cx));
                self.collect_search(batches, worker, |reader, batch, cx| reader.document.pdf().update(cx, |pdf, cx| pdf.append_search_page(batch, cx)), cx);
            }
        }
        cx.notify();
        true
    }

    fn collect_search<T: 'static>(&mut self, batches: Receiver<T>, worker: Task<()>, append: fn(&mut Self, T, &mut Context<Self>), cx: &mut Context<Self>) {
        self.search.task = Some(cx.spawn(async move |this, cx| {
            while let Ok(batch) = batches.recv().await {
                if this
                    .update(cx, |reader, cx| {
                        append(reader, batch, cx);
                        reader.rebuild_search_results(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
            drop(batches);
            worker.await;
        }));
    }

    pub(crate) fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search.query = None;
        self.search.pending = false;
        self.reset_search_results(cx);
    }

    fn reset_search_results(&mut self, cx: &mut Context<Self>) {
        // Dropping the task stops delivery for either format. Closing the HTML
        // receiver also cancels its CPU scan between matches/documents.
        self.search.clear();
        let options = self.search_options();
        match &self.document {
            Document::Epub(document) => document.renderer.update(cx, |renderer, cx| renderer.apply(RendererCommand::SetSearchResults { query: String::new(), options, results: Vec::new() }, cx)),
            Document::Pdf(document) => document.update(cx, |pdf, cx| pdf.clear_search(cx)),
            Document::Comic(_) => {}
        }
        cx.notify();
    }

    pub(crate) fn rebuild_search_results(&mut self, cx: &mut Context<Self>) {
        let (groups, total) = match &self.document {
            Document::Epub(_) => {
                let matches = &self.search.matches;
                let groups = self.toc.epub_chapter_groups(matches.iter().map(|hit| match &hit.target {
                    BookSearchTarget::SourceCfi(cfi) => self.toc.ordinal_for_cfi(cfi),
                    BookSearchTarget::LocalOccurrence(_) => self.toc.ordinal_for_document(hit.doc),
                }));
                (groups, matches.len())
            }
            Document::Pdf(document) => {
                let matches = document.read(cx).search_results();
                (self.toc.pdf_chapter_groups(matches.iter().map(|hit| hit.page_index())), matches.len())
            }
            Document::Comic(_) => (Default::default(), 0),
        };
        self.search.regroup(groups, total);
        cx.notify();
    }

    pub(crate) fn search_excerpt(&self, index: usize, cx: &App) -> Option<(String, &str, SearchOptions)> {
        let excerpt = match &self.document {
            Document::Epub(_) => self.search.matches.get(index)?.excerpt.clone(),
            Document::Pdf(document) => document.read(cx).search_results().get(index)?.excerpt().to_owned(),
            Document::Comic(_) => return None,
        };
        Some((excerpt, self.search.query.as_deref().unwrap_or_default(), self.search_options()))
    }

    pub(crate) fn open_search_result(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.search.total {
            return;
        }
        self.prepare_navigation(cx);
        self.search.current = Some(index);
        self.search.reveal_match(index);
        match &self.document {
            Document::Epub(document) => {
                let options = self.search_options();
                document.renderer.update(cx, |renderer, cx| {
                    let index = if options.scope == SearchScope::WholeBook {
                        let Some(hit) = self.search.matches.get(index).cloned() else { return };
                        renderer.apply(RendererCommand::SetSearchResults { query: self.search.query.clone().unwrap_or_default(), options, results: vec![hit] }, cx);
                        0
                    } else {
                        index
                    };
                    renderer.apply(RendererCommand::NavigateSearchTo(index), cx);
                });
                #[cfg(all(any(feature = "native-tts", target_arch = "wasm32"), not(feature = "kobo")))]
                self.tts_navigation_changed(cx);
            }
            Document::Pdf(document) => document.update(cx, |pdf, cx| pdf.go_to_search_hit(index, cx)),
            Document::Comic(_) => {}
        }
        cx.notify();
    }
}

impl ReaderView {
    pub(crate) fn search_position(&self) -> (usize, usize) {
        (self.search.current.map_or(0, |index| index + 1), self.search.total)
    }

    pub(crate) fn search_navigate(&mut self, direction: i8, cx: &mut Context<Self>) {
        if self.apply_pending_search(cx) {
            return;
        }
        let total = self.search.total;
        if total == 0 {
            return;
        }
        let index = match (self.search.current, direction < 0) {
            (None, true) => total - 1,
            (None, false) => 0,
            (Some(index), true) => (index + total - 1) % total,
            (Some(index), false) => (index + 1) % total,
        };
        self.open_search_result(index, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrift_column_paginator::BookSearchMatch;
    use std::cell::Cell;

    use gpui::prelude::*;
    use gpui::{Context, Render, TestAppContext, Window, div, px};
    use skrift_column_paginator::SearchOptions;
    use ui_components as components;

    use crate::shell::reader::toc::TocState;
    use crate::shell::sidebar::chapter_groups::SidebarRow;
    use crate::shell::sidebar::{search, sidebar_list};

    #[gpui::test]
    fn streamed_results_without_an_outline_keep_original_indices_in_a_flat_list(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.add_window_view(|window, cx| {
            let mut search = SearchState::new(window, cx);
            search.matches = [0, 0, 2].into_iter().map(|document| BookSearchMatch { doc: document, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }).collect::<Vec<_>>().into();
            search.regroup(TocState::default().pdf_chapter_groups(search.matches.iter().map(|hit| hit.doc)), search.matches.len());
            search.matches.append([2, 3].into_iter().map(|document| BookSearchMatch { doc: document, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }).collect::<Vec<_>>().into());
            search.regroup(TocState::default().pdf_chapter_groups(search.matches.iter().map(|hit| hit.doc)), search.matches.len());
            assert_eq!(
                search.state.rows,
                [
                    SidebarRow::SearchMatch { index: 0, depth: 0 },
                    SidebarRow::SearchMatch { index: 1, depth: 0 },
                    SidebarRow::SearchMatch { index: 2, depth: 0 },
                    SidebarRow::SearchMatch { index: 3, depth: 0 },
                    SidebarRow::SearchMatch { index: 4, depth: 0 }
                ]
            );
            let generation = search.generation;
            search.clear();
            search.matches.append(vec![BookSearchMatch { doc: 7, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }].into());
            search.regroup(TocState::default().pdf_chapter_groups([7]), search.matches.len());
            assert_ne!(search.generation, generation);
            assert_eq!(search.matches.len(), 1);
            assert_eq!(search.state.rows, [SidebarRow::SearchMatch { index: 0, depth: 0 }]);
            SearchTest { search, rendered: Cell::new(0), clicked: None }
        });
    }

    struct SearchTest {
        search: SearchState,
        rendered: Cell<usize>,
        clicked: Option<usize>,
    }

    impl Render for SearchTest {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(320.0)).h(px(300.0)).child(sidebar_list::panel("test-pdf-search", &cx.entity(), &self.search.state.list, components::browser_theme(cx), |this, row, target, theme, _, _| {
                this.rendered.set(this.rendered.get() + 1);
                match this.search.state.rows.get(row) {
                    Some(SidebarRow::Branch(branch)) => components::reader_annotation_group_heading(branch.title.clone(), theme).into_any_element(),
                    Some(SidebarRow::SearchMatch { index, .. }) => {
                        let index = *index;
                        let target = target.downgrade();
                        search::result_row(index, 0, "An excerpt containing the search term, spanning several lines at sidebar width.".into(), "search", SearchOptions::default(), false, theme)
                            .debug_selector(move || format!("test-search-hit-{index}"))
                            .on_click(move |_, _, cx| {
                                let _ = target.update(cx, |this, _| this.clicked = Some(index));
                            })
                            .into_any_element()
                    }
                    _ => div().into_any_element(),
                }
            }))
        }
    }

    #[gpui::test]
    fn large_search_renders_a_bounded_window_and_navigates_to_distant_hits(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut search = SearchState::new(window, cx);
            search.matches = (0..10_000).map(|index| BookSearchMatch { doc: index / 10, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }).collect::<Vec<_>>().into();
            search.regroup(TocState::default().pdf_chapter_groups(search.matches.iter().map(|hit| hit.doc)), search.matches.len());
            SearchTest { search, rendered: Cell::new(0), clicked: None }
        });
        assert!(cx.debug_bounds("test-search-hit-0").is_some());
        assert!(cx.debug_bounds("test-search-hit-9999").is_none());
        view.read_with(cx, |view, _| assert!(view.rendered.get() < 100, "must not build the full result set"));
        view.read_with(cx, |view, _| assert!(view.search.state.list.max_offset_for_scrollbar().y > px(100_000.0), "the scrollbar must include unvisited results"));
        view.update(cx, |view, cx| {
            view.rendered.set(0);
            view.search.reveal_match(9_999);
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let last = cx.debug_bounds("test-search-hit-9999").unwrap();
        assert!(cx.debug_bounds("test-search-hit-0").is_none());
        view.read_with(cx, |view, _| assert!(view.rendered.get() < 100, "jumping must not measure every intervening result"));
        cx.simulate_click(last.center(), Default::default());
        view.read_with(cx, |view, _| assert_eq!(view.clicked, Some(9_999)));
        view.update(cx, |view, cx| {
            let before = view.search.state.list.logical_scroll_top();
            view.search.matches.append((10_000..10_002).map(|index| BookSearchMatch { doc: index / 10, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }).collect::<Vec<_>>().into());
            view.search.regroup(TocState::default().pdf_chapter_groups(view.search.matches.iter().map(|hit| hit.doc)), view.search.matches.len());
            assert_eq!(view.search.state.list.logical_scroll_top().item_ix, before.item_ix);
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("test-search-hit-9999").is_some(), "streamed results must preserve the scroll position");
        view.update(cx, |view, cx| {
            view.search.clear();
            view.search.matches.append(vec![BookSearchMatch { doc: 5, target: BookSearchTarget::LocalOccurrence(0), excerpt: String::new() }].into());
            view.search.regroup(TocState::default().pdf_chapter_groups([5]), view.search.matches.len());
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("test-search-hit-0").is_some());
        assert!(cx.debug_bounds("test-search-hit-9999").is_none());
    }
}

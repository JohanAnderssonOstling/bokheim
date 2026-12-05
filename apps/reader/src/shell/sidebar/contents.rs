//! Table-of-contents presentation and pointer/keyboard navigation.

use crate::settings::SidebarTab;
use book_model::{BookLocation, normalize_search_text};
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, ScrollStrategy, Window, div, px, uniform_list};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::list::ListItem;
use gpui_component::tree::{TreeItem, TreeState, tree};
use ui_components as components;

use crate::shell::reader::{Document, ReaderView};
use skrift_column_paginator::RendererCommand;
use ui_text::text;

pub(crate) struct ContentsPanel {
    input: Entity<InputState>,
    tree: Entity<TreeState>,
    roots: Vec<TreeItem>,
    query: String,
    unfiltered_selection: Option<TreeItem>,
}

impl ContentsPanel {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx).keyboard_navigation(false));
        let input = SidebarTab::Contents.query_input(window, cx);
        cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.set_query(&input.read(cx).value(), cx),
            InputEvent::PressEnter { .. } => this.tree.update(cx, |tree, cx| tree.focus(window, cx)),
            _ => {}
        })
        .detach();
        Self { input, tree, roots: Vec::new(), query: String::new(), unfiltered_selection: None }
    }

    fn is_nested(&self) -> bool {
        self.roots.iter().any(|item| !item.children.is_empty())
    }

    pub(crate) fn set_items(&mut self, items: Vec<TreeItem>, cx: &mut Context<Self>) {
        self.roots = items;
        let selected = self.tree.read(cx).selected_item().cloned();
        self.rebuild(selected, cx);
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let query = normalize_search_text(query);
        if self.query == query {
            return;
        }
        let selected = self.tree.read(cx).selected_item().cloned();
        if self.query.is_empty() {
            self.unfiltered_selection = selected.clone();
        }
        self.query = query;
        let selected = if self.query.is_empty() { self.unfiltered_selection.take() } else { selected };
        self.rebuild(selected, cx);
    }

    fn rebuild(&mut self, selected: Option<TreeItem>, cx: &mut Context<Self>) {
        let items = if self.query.is_empty() { self.roots.clone() } else { filtered_items(&self.roots, &self.query) };
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            tree.set_selected_item(selected.as_ref(), cx);
            if tree.selected_index().is_none() && !self.query.is_empty() {
                let first_match = tree.entries().iter().position(|entry| !entry.is_disabled() && normalize_search_text(&entry.item().label).contains(&self.query));
                tree.set_selected_index(first_match, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.tree.update(cx, |tree, cx| tree.focus(window, cx));
    }

    pub(crate) fn select(&self, id: Option<String>, cx: &mut App) {
        self.tree.update(cx, |tree, cx| {
            let selected = id.map(|id| TreeItem::new(id.clone(), id));
            tree.set_selected_item(selected.as_ref(), cx);
            if let Some(selected) = selected {
                tree.reveal_item(&selected.id, ScrollStrategy::Center, cx);
            }
        });
    }

    fn render_filter(&self, reset: components::Button, theme: components::BrowserTheme, cx: &App) -> Div {
        let filter = SidebarTab::Contents.render_query(&self.input, theme).child(reset);
        div().flex_none().w_full().child(filter).when(!self.query.is_empty() && self.tree.read(cx).entries().is_empty(), |panel| {
            panel.child(components::supporting_text(text!(reader::no_chapters_match_your_filter), theme).debug_selector(|| "reader-toc-filter-empty".into()).p(px(12.0)))
        })
    }
}

/// Fresh item states expand matching descendants without unfolding the saved
/// unfiltered tree. IDs, disabled headings, and hierarchy remain intact.
fn filtered_items(items: &[TreeItem], query: &str) -> Vec<TreeItem> {
    items
        .iter()
        .filter_map(|item| {
            let children = filtered_items(&item.children, query);
            if children.is_empty() && !normalize_search_text(&item.label).contains(query) {
                return None;
            }
            Some(TreeItem::new(item.id.clone(), item.label.clone()).disabled(item.is_disabled()).expanded(true).children(children))
        })
        .collect()
}

impl ReaderView {
    pub(crate) fn render_contents_panel(&self, theme: components::BrowserTheme, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Document::Comic(comic) = &self.document {
            let comic = comic.clone();
            return uniform_list(
                "comic-page-list",
                comic.read(cx).reader.pages.len(),
                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                    let document = comic.read(cx);
                    range
                        .map(|index| {
                            let label = document.reader.pages[index].bookmark.as_ref().map(|name| format!(text!(reader::page_with_bookmark), index + 1, name = name)).unwrap_or_else(|| format!(text!(reader::page), index + 1));
                            components::reader_state_card(("comic-page", index), index == document.current_page(), theme).focusable().tab_stop(true).h(px(44.0)).flex_none().cursor_pointer().child(label).on_click(cx.listener(
                                move |reader, _, window, cx| {
                                    let Document::Comic(comic) = &reader.document else { return };
                                    comic.update(cx, |comic, cx| comic.go_to(index, cx));
                                    if components::uses_mobile_reader_controls(window) {
                                        reader.hide_sidebar(window, cx);
                                    }
                                },
                            ))
                        })
                        .collect()
                }),
            )
            .size_full()
            .into_any_element();
        }
        let reset = components::contents_read_reset_button("reset-chapter-read-status").on_click(cx.listener(|reader, _, _, cx| {
            if reader.document.is_durable() {
                let operation = reader.library.reset_read_status(reader.locator.book_id());
                reader.library.save("reset chapter read status", async move { operation.await.map(|_| ()) });
            }
            reader.toc.read_status.reset();
            cx.notify();
        }));
        let contents = self.contents.read(cx);
        let tree = contents.tree.clone();
        let nested = contents.is_nested();
        let filter = contents.render_filter(reset, theme, cx);
        let toc = reader_toc_tree(&tree, nested, &cx.entity(), theme);
        components::reader_toc(theme).child(filter).child(toc).into_any_element()
    }

    fn open_toc(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.toc.link_for_id(id) else { return };
        match &self.document {
            Document::Comic(_) => return,
            Document::Epub(document) => {
                let command = match link {
                    BookLocation::Document(href) => RendererCommand::NavigateToHref(href.clone()),
                    BookLocation::Epub(_) => {
                        let Some(cfi) = document.book.resolve_cfi(link) else { return };
                        RendererCommand::NavigateToCfi(cfi)
                    }
                    _ => return,
                };
                self.navigate_epub(command, cx);
            }
            Document::Pdf(document) => {
                let Some(page) = link.page_index() else { return };
                let pdf = document.clone();
                self.prepare_navigation(cx);
                pdf.update(cx, |pdf, cx| pdf.set_page(page as usize, cx));
            }
        }
        if components::uses_mobile_reader_controls(window) {
            self.hide_sidebar(window, cx);
        } else {
            self.contents.update(cx, |contents, cx| contents.focus(window, cx));
        }
    }
}

fn reader_toc_tree(toc_tree: &Entity<TreeState>, nested: bool, target: &Entity<ReaderView>, theme: components::BrowserTheme) -> AnyElement {
    let target = target.clone();
    div().size_full().min_h_0().flex_1()
        .child(
            tree(toc_tree, move |index, entry, _selected, _window, cx| {
                let item = entry.item();
                let id = item.id.to_string();
                let navigation_target = target.clone();
                // Query the in-memory owner only for rows the list renders.
                let reader = target.read(cx);
                let row = components::ContentsRow {
                    depth: entry.depth(),
                    has_children: entry.is_folder(),
                    expanded: entry.is_expanded(),
                    read: reader.toc.is_read(&item.id),
                    selected: reader.toc.is_active(&item.id),
                    timing: None,
                };
                // The tree toggles an entry when its row is clicked, so navigation
                // hangs on the title, which stops the click reaching the row.
                let title = components::contents_title(("reader-toc-title", index), item.label.clone()).debug_selector(move || format!("reader-toc-title-{index}")).on_click(move |_, window, cx| {
                    navigation_target.update(cx, |reader, cx| reader.open_toc(&id, window, cx));
                });
                // The tree insists on a `ListItem` for its expansion click; the row inside it is the shared one, so a
                // sidebar entry and a chapter in the player are the same drawing.
                // Rows are content-sized, so a two-line title keeps the row's own
                // padding above and below it.
                ListItem::new(("reader-toc-item", index)).w_full().min_w_0().p_0().child(
                    components::contents_row(("reader-toc-row", index), row, nested.then(|| components::contents_disclosure(("reader-toc-disclosure", index), row, theme)), title, true, theme)
                        .debug_selector(move || format!("reader-toc-row-{index}"))
                        .min_h_0()
                        .line_height_auto(),
                )
            })
            .pr(px(components::READER_SCROLLBAR_GUTTER_PX)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn chapters() -> Vec<TreeItem> {
        vec![
            TreeItem::new("part", "Part one").disabled(true).children([TreeItem::new("chapter-one.xhtml", "A distant beginning"), TreeItem::new("subpart", "Subpart").child(TreeItem::new("chapter-two.xhtml#cafe", "Café society"))]),
            TreeItem::new("appendix.xhtml", "Appendix"),
        ]
    }

    #[test]
    fn filtering_matches_normalized_titles_and_keeps_display_text() {
        let items = chapters();
        let filtered = filtered_items(&items, "cafe society");
        let chapter = &filtered[0].children[0].children[0];
        assert_eq!(chapter.id, "chapter-two.xhtml#cafe");
        assert_eq!(chapter.label, "Café society");
    }

    struct FilterTest {
        tree: Entity<TreeState>,
        filter: Entity<ContentsPanel>,
    }

    impl Render for FilterTest {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = components::browser_theme(cx);
            components::reader_toc(theme).w(px(300.0)).h(px(420.0)).child(self.filter.read(cx).render_filter(components::contents_read_reset_button("reset-chapter-read-status"), theme, cx))
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<FilterTest>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (root, visual) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let filter = cx.new(|cx| ContentsPanel::new(window, cx));
                let tree = filter.read(cx).tree.clone();
                cx.observe(&filter, |_, _, cx| cx.notify()).detach();
                filter.update(cx, |filter, cx| filter.set_items(chapters(), cx));
                tree.update(cx, |tree, cx| tree.set_selected_index(Some(1), cx));
                FilterTest { tree, filter }
            });
            gpui_component::Root::new(view, window, cx)
        });
        let view = visual.update(|_, cx| root.read(cx).view().clone().downcast::<FilterTest>().ok().unwrap());
        (view, visual)
    }

    fn set_query(view: &Entity<FilterTest>, value: &str, cx: &mut VisualTestContext) {
        view.update_in(cx, |view, window, cx| {
            let input = view.filter.read(cx).input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.simulate_keystrokes("secondary-a backspace");
        if !value.is_empty() {
            cx.simulate_input(value);
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn filtering_reveals_matching_descendants_and_restores_folds_and_selection(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        set_query(&view, " CAFÉ ", cx);
        view.read_with(cx, |view, cx| {
            let tree = view.tree.read(cx);
            let ids = tree.entries().iter().map(|entry| entry.item().id.as_ref()).collect::<Vec<_>>();
            assert_eq!(ids, ["part", "subpart", "chapter-two.xhtml#cafe"]);
            assert_eq!(tree.selected_item().unwrap().id, "chapter-two.xhtml#cafe");
            assert!(tree.entries()[0].is_disabled());
            assert!(!view.filter.read(cx).roots[0].is_expanded());
        });
        set_query(&view, "not a chapter", cx);
        view.read_with(cx, |view, cx| assert!(view.tree.read(cx).entries().is_empty()));
        assert!(cx.debug_bounds("reader-toc-filter-empty").is_some());
        set_query(&view, "", cx);
        view.read_with(cx, |view, cx| {
            let tree = view.tree.read(cx);
            assert_eq!(tree.entries().len(), 2);
            assert!(!tree.entries()[0].is_expanded());
            assert_eq!(tree.selected_item().unwrap().id, "appendix.xhtml");
        });
        assert!(cx.debug_bounds("reader-toc-filter-empty").is_none());
    }

    #[gpui::test]
    fn positional_ids_keep_duplicate_chapters_distinct_when_filtered(cx: &mut TestAppContext) {
        use crate::shell::reader::toc::TocState;
        use book_content::BookToc;
        use book_model::BookTocEntry;

        let mut toc = TocState::default();
        let chapter = || BookTocEntry { title: "Chapter".into(), target: "shared.xhtml".into(), children: vec![] };
        let entries = vec![BookTocEntry { title: "Part".into(), target: "shared.xhtml".into(), children: vec![chapter(), chapter()] }, BookTocEntry { title: "Appendix".into(), target: "appendix.xhtml".into(), children: vec![] }];
        let resolutions = BookToc::resolve(&entries, |_| Some((0, None)));
        toc.set(entries, resolutions);
        let (view, cx) = setup(cx);
        view.update(cx, |view, cx| view.filter.update(cx, |filter, cx| filter.set_items(toc.tree_items(), cx)));
        set_query(&view, "chapter", cx);
        view.read_with(cx, |view, cx| {
            let tree = view.tree.read(cx);
            let ids = tree.entries().iter().map(|entry| entry.item().id.as_ref()).collect::<Vec<_>>();
            assert_eq!(ids, ["toc-0", "toc-1", "toc-2"]);
        });
        view.update(cx, |view, cx| view.tree.update(cx, |tree, cx| tree.set_selected_index(Some(2), cx)));
        view.read_with(cx, |view, cx| {
            let selected = view.tree.read(cx).selected_item().unwrap();
            assert_eq!(selected.id, "toc-2");
            assert_eq!(toc.link_for_id(&selected.id), Some("shared.xhtml"));
        });
        set_query(&view, "", cx);
        view.read_with(cx, |view, cx| {
            let tree = view.tree.read(cx);
            assert_eq!(tree.entries().len(), 2);
            assert!(!tree.entries()[0].is_expanded());
        });
    }
}

//! Chapter grouping and disclosure state shared by notes, bookmarks, and search.

use book_model::BookTocEntry;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, ListAlignment, ListState, SharedString, Window, px};
use std::collections::{HashMap, HashSet};
use ui_components as components;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ChapterGroups {
    pub(crate) branches: Vec<ChapterBranch>,
    /// Item indices without a matching contents entry.
    pub(crate) other: Vec<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ChapterBranch {
    /// Position in the full publisher tree, before pruning empty entries.
    pub(crate) id: usize,
    pub(crate) title: String,
    pub(crate) items: Vec<usize>,
    pub(crate) children: Vec<ChapterBranch>,
}

impl ChapterGroups {
    /// Group item indices under publisher entries identified by their full
    /// preorder ordinal. Empty branches are pruned without changing their IDs.
    pub(crate) fn new(entries: &[BookTocEntry], ordinals: impl IntoIterator<Item = Option<usize>>) -> Self {
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut other = Vec::new();
        for (index, ordinal) in ordinals.into_iter().enumerate() {
            if let Some(ordinal) = ordinal {
                groups.entry(ordinal).or_default().push(index);
            } else {
                other.push(index);
            }
        }
        fn visit(entries: &[BookTocEntry], groups: &mut HashMap<usize, Vec<usize>>, next: &mut usize) -> Vec<ChapterBranch> {
            let mut branches = Vec::new();
            for entry in entries {
                let id = *next;
                *next += 1;
                let items = groups.remove(&id).unwrap_or_default();
                let children = visit(&entry.children, groups, next);
                if !items.is_empty() || !children.is_empty() {
                    branches.push(ChapterBranch { id, title: entry.title.clone(), items, children });
                }
            }
            branches
        }
        let branches = visit(entries, &mut groups, &mut 0);
        other.extend(groups.into_values().flatten());
        other.sort_unstable();
        Self { branches, other }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SidebarRow {
    Branch(SidebarBranch),
    Heading(String),
    Card { index: usize, depth: usize, id: SharedString, modified_at: u64 },
    SearchMatch { index: usize, depth: usize },
    Empty(&'static str),
}

pub(crate) struct ChapterState {
    collapsed: HashSet<usize>,
    pub(crate) filter: String,
    filtered_collapsed: HashSet<usize>,
    selected_id: Option<String>,
    pub(crate) rows: Vec<SidebarRow>,
    pub(crate) list: ListState,
}

impl Default for ChapterState {
    fn default() -> Self {
        Self { collapsed: HashSet::new(), filter: String::new(), filtered_collapsed: HashSet::new(), selected_id: None, rows: Vec::new(), list: ListState::new(0, ListAlignment::Top, px(100.0)) }
    }
}

impl ChapterState {
    /// Flatten expanded branches for either annotations or search, retaining
    /// publisher IDs and the caller's item identities and revision metadata.
    pub(crate) fn append_branches(&self, branches: &[ChapterBranch], depth: usize, rows: &mut Vec<SidebarRow>, item: impl Fn(usize, usize) -> SidebarRow + Copy) {
        for branch in branches {
            let expanded = self.expanded(branch.id);
            rows.push(SidebarRow::Branch(SidebarBranch { id: branch.id, title: branch.title.clone(), depth, expanded }));
            if expanded {
                rows.extend(branch.items.iter().map(|&index| item(index, depth + 1)));
                self.append_branches(&branch.children, depth + 1, rows, item);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.collapsed.clear();
        self.filter.clear();
        self.filtered_collapsed.clear();
        self.selected_id = None;
        self.rows.clear();
        self.list.reset(0);
    }

    /// Show matches immediately, while retaining the unfiltered disclosure state.
    pub(crate) fn set_filter(&mut self, query: &str) {
        let query = book_model::normalize_search_text(query);
        if self.filter != query {
            self.filter = query;
            self.filtered_collapsed.clear();
        }
    }

    fn collapsed_mut(&mut self) -> &mut HashSet<usize> {
        if self.filter.is_empty() { &mut self.collapsed } else { &mut self.filtered_collapsed }
    }

    pub(crate) fn expanded(&self, id: usize) -> bool {
        let collapsed = if self.filter.is_empty() { &self.collapsed } else { &self.filtered_collapsed };
        !collapsed.contains(&id)
    }

    pub(crate) fn set_expanded(&mut self, id: usize, expanded: bool) {
        if expanded {
            self.collapsed_mut().remove(&id);
        } else {
            self.collapsed_mut().insert(id);
        }
    }

    /// Selecting a passage in the document reveals its card, even if its
    /// ancestors were folded. A subsequent manual collapse stays collapsed.
    /// Returns whether the selection changed, so callers can scroll after rebuilding rows.
    pub(crate) fn reveal_selected(&mut self, tree: &ChapterGroups, selected_id: Option<&str>, selected_index: Option<usize>) -> bool {
        if self.selected_id.as_deref() == selected_id {
            return false;
        }
        self.selected_id = selected_id.map(str::to_owned);
        let Some(index) = selected_index else { return true };
        fn reveal(branches: &[ChapterBranch], index: usize, collapsed: &mut HashSet<usize>) -> bool {
            for branch in branches {
                if branch.items.contains(&index) || reveal(&branch.children, index, collapsed) {
                    collapsed.remove(&branch.id);
                    return true;
                }
            }
            false
        }
        let collapsed = self.collapsed_mut();
        if !collapsed.is_empty() {
            reveal(&tree.branches, index, collapsed);
        }
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SidebarBranch {
    pub(crate) id: usize,
    pub(crate) title: String,
    pub(crate) depth: usize,
    pub(crate) expanded: bool,
}

impl SidebarBranch {
    pub(crate) fn render<C: 'static>(&self, target: &Entity<C>, ids: (&'static str, &'static str), theme: components::BrowserTheme, window: &Window, toggle: fn(&mut C, usize, bool, &mut Context<C>)) -> AnyElement {
        let Self { id, depth, expanded, .. } = *self;
        let (row_id, disclosure_id) = ids;
        let row = components::ContentsRow { depth, has_children: true, expanded, ..Default::default() };
        components::contents_row((row_id, id), row, Some(components::contents_disclosure((disclosure_id, id), row, theme)), self.title.clone(), true, theme)
            .flex_none()
            .debug_selector(move || format!("{row_id}-{id}"))
            .focusable()
            .tab_stop(true)
            .on_click(window.listener_for(target, move |this, _, _, cx| toggle(this, id, !expanded, cx)))
            .on_key_down(window.listener_for(target, move |this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.modifiers != gpui::Modifiers::default() {
                    return;
                }
                let expanded = match event.keystroke.key.as_str() {
                    "left" => false,
                    "right" => true,
                    "enter" | "space" => !expanded,
                    _ => return,
                };
                toggle(this, id, expanded, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }
}

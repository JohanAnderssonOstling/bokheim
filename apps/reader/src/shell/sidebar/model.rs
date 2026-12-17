//! Publication group assignments and common sidebar row state.

use book_model::{BookTocEntry, normalize_search_text};
use gpui::{ListAlignment, ListOffset, ListState, SharedString, px};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use ui_components::replace_list_rows;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum GroupId {
    TocEntry(usize),
    PdfPage(usize),
}

/// Each item has one assignment. Groups refer to the publication tree or a page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChapterGroups {
    pub(crate) items: BTreeMap<GroupId, Vec<usize>>,
    pub(crate) other: Vec<usize>,
}

impl ChapterGroups {
    pub(crate) fn with_page_fallback(mut self, page_for: impl Fn(usize) -> Option<usize>) -> Self {
        self.other.retain(|&index| {
            let Some(page) = page_for(index) else { return true };
            self.items.entry(GroupId::PdfPage(page)).or_default().push(index);
            false
        });
        self
    }

    pub(crate) fn new(entry_count: usize, ordinals: impl IntoIterator<Item = Option<usize>>) -> Self {
        let mut result = Self::default();
        for (index, ordinal) in ordinals.into_iter().enumerate() {
            if let Some(ordinal) = ordinal.filter(|ordinal| *ordinal < entry_count) {
                result.items.entry(GroupId::TocEntry(ordinal)).or_default().push(index);
            } else {
                result.other.push(index);
            }
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowKey {
    Group(GroupId),
    Annotation(SharedString),
    SearchMatch { generation: u64, index: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SidebarRow {
    Group { id: GroupId, title: String, depth: usize, expanded: bool, has_children: bool },
    Heading(String),
    Card { index: usize, depth: usize, id: SharedString, modified_at: u64 },
    SearchMatch { generation: u64, index: usize, depth: usize },
}

impl SidebarRow {
    pub(crate) fn key(&self) -> Option<RowKey> {
        match self {
            Self::Group { id, .. } => Some(RowKey::Group(*id)),
            Self::Card { id, .. } => Some(RowKey::Annotation(id.clone())),
            Self::SearchMatch { generation, index, .. } => Some(RowKey::SearchMatch { generation: *generation, index: *index }),
            Self::Heading(_) => None,
        }
    }

    fn at_depth(mut self, depth: usize) -> Self {
        match &mut self {
            Self::Card { depth: value, .. } | Self::SearchMatch { depth: value, .. } => *value = depth,
            _ => {}
        }
        self
    }
}

/// Panel-specific data. Hierarchy, folds, selection, and row updates are common.
#[derive(Default)]
pub(crate) struct SidebarData<'a> {
    pub(crate) groups: Cow<'a, ChapterGroups>,
    pub(crate) items: Vec<Option<SidebarRow>>,
    pub(crate) leading: Vec<SidebarRow>,
    pub(crate) other_heading: Option<String>,
    pub(crate) selected: Option<RowKey>,
    pub(crate) contents: bool,
}

impl SidebarData<'_> {
    pub(crate) fn contents(selected: Option<usize>) -> SidebarData<'static> {
        SidebarData { selected: selected.map(|ordinal| RowKey::Group(GroupId::TocEntry(ordinal))), contents: true, ..Default::default() }
    }

    pub(crate) fn search(groups: &ChapterGroups, generation: u64, total: usize, current: Option<usize>) -> SidebarData<'_> {
        SidebarData {
            groups: Cow::Borrowed(groups),
            items: (0..total).map(|index| Some(SidebarRow::SearchMatch { generation, index, depth: 0 })).collect(),
            selected: current.map(|index| RowKey::SearchMatch { generation, index }),
            ..Default::default()
        }
    }
}

pub(crate) struct SidebarState {
    collapsed: HashSet<GroupId>,
    pub(crate) filter: String,
    query: String,
    filtered_collapsed: HashSet<GroupId>,
    selected: Option<RowKey>,
    pub(crate) cursor: Option<RowKey>,
    unfiltered_cursor: Option<RowKey>,
    pub(crate) rows: Vec<SidebarRow>,
    pub(crate) list: ListState,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            collapsed: HashSet::new(),
            filter: String::new(),
            query: String::new(),
            filtered_collapsed: HashSet::new(),
            selected: None,
            cursor: None,
            unfiltered_cursor: None,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(80.0)),
        }
    }
}

impl SidebarState {
    pub(crate) fn set_filter(&mut self, query: &str) -> bool {
        if self.query == query {
            return false;
        }
        if self.filter.is_empty() {
            self.unfiltered_cursor = self.cursor.clone();
        }
        self.query = query.to_owned();
        self.filter = normalize_search_text(query);
        self.filtered_collapsed.clear();
        if self.filter.is_empty() {
            self.cursor = self.unfiltered_cursor.take();
        }
        true
    }

    fn collapsed_mut(&mut self) -> &mut HashSet<GroupId> {
        if self.filter.is_empty() { &mut self.collapsed } else { &mut self.filtered_collapsed }
    }

    pub(crate) fn expanded(&self, id: GroupId) -> bool {
        let collapsed = if self.filter.is_empty() { &self.collapsed } else { &self.filtered_collapsed };
        !collapsed.contains(&id)
    }

    pub(crate) fn set_expanded(&mut self, id: GroupId, expanded: bool) -> bool {
        let changed = if expanded { self.collapsed_mut().remove(&id) } else { self.collapsed_mut().insert(id) };
        // A collapsed group remains the keyboard cursor after its children go away.
        self.cursor = Some(RowKey::Group(id));
        changed
    }

    pub(crate) fn cursor_row(&self) -> Option<&SidebarRow> {
        let key = self.cursor.as_ref()?;
        self.rows.iter().find(|row| row.key().as_ref() == Some(key))
    }

    pub(crate) fn move_cursor(&mut self, forward: bool) {
        let current = self.cursor.as_ref().and_then(|key| self.rows.iter().position(|row| row.key().as_ref() == Some(key)));
        let next = if forward {
            self.rows.iter().enumerate().skip(current.map_or(0, |index| index + 1)).find(|(_, row)| row.key().is_some())
        } else {
            self.rows.iter().enumerate().take(current.unwrap_or(self.rows.len())).rev().find(|(_, row)| row.key().is_some())
        };
        if let Some((index, row)) = next {
            self.cursor = row.key();
            reveal_row(&self.list, index);
        }
    }

    pub(crate) fn replace(&mut self, entries: &[BookTocEntry], mut data: SidebarData<'_>) {
        let selection_changed = self.selected != data.selected;
        self.selected = data.selected.clone();
        if selection_changed {
            self.reveal_selection(entries, &data);
        }
        let mut rows = std::mem::take(&mut data.leading);
        let mut ordinal = 0;
        self.append_entries(entries, &mut ordinal, 0, &mut data, &mut rows);
        for (&id, indices) in &data.groups.items {
            let GroupId::PdfPage(page) = id else { continue };
            let start = rows.len();
            rows.push(SidebarRow::Group { id, title: format!(ui_text::text!(reader::page), page + 1), depth: 0, expanded: self.expanded(id), has_children: true });
            Self::append_items(indices, 1, &mut data.items, &mut rows);
            Self::finish_group(start, false, &mut rows);
        }
        let other_start = rows.len();
        Self::append_items(&data.groups.other, 0, &mut data.items, &mut rows);
        if rows.len() > other_start
            && let Some(title) = data.other_heading
        {
            rows.insert(other_start, SidebarRow::Heading(title));
        }
        replace_list_rows(std::slice::from_ref(&self.list), &mut self.rows, rows);
        if selection_changed && let Some(index) = self.rows.iter().position(|row| row.key().is_some() && row.key() == self.selected) {
            self.cursor = self.selected.clone();
            reveal_row(&self.list, index);
        }
        if self.cursor_row().is_none() {
            self.cursor = self.rows.iter().find_map(SidebarRow::key);
        }
    }

    fn append_items(indices: &[usize], depth: usize, items: &mut [Option<SidebarRow>], rows: &mut Vec<SidebarRow>) {
        rows.extend(indices.iter().filter_map(|&index| items.get_mut(index)?.take().map(|row| row.at_depth(depth))));
    }

    /// One traversal decides matching ancestry and constructs the visible rows.
    fn append_entries(&self, entries: &[BookTocEntry], ordinal: &mut usize, depth: usize, data: &mut SidebarData<'_>, rows: &mut Vec<SidebarRow>) {
        for entry in entries {
            let id = GroupId::TocEntry(*ordinal);
            *ordinal += 1;
            let start = rows.len();
            rows.push(SidebarRow::Group { id, title: entry.title.clone(), depth, expanded: self.expanded(id), has_children: false });
            if let Some(indices) = data.groups.items.get(&id) {
                Self::append_items(indices, depth + 1, &mut data.items, rows);
            }
            self.append_entries(&entry.children, ordinal, depth + 1, data, rows);
            let matches = data.contents && (self.filter.is_empty() || normalize_search_text(&entry.title).contains(&self.filter));
            Self::finish_group(start, matches, rows);
        }
    }

    fn finish_group(start: usize, matches: bool, rows: &mut Vec<SidebarRow>) {
        let has_children = rows.len() > start + 1;
        if !matches && !has_children {
            rows.truncate(start);
        } else if let SidebarRow::Group { has_children: value, expanded, .. } = &mut rows[start] {
            *value = has_children;
            if !*expanded {
                rows.truncate(start + 1);
            }
        }
    }

    /// Only a new document selection unfolds ancestors. Manual folds persist.
    fn reveal_selection(&mut self, entries: &[BookTocEntry], data: &SidebarData<'_>) {
        let Some(selected) = &data.selected else { return };
        let (group, include_group) = match selected {
            RowKey::Group(id) => (Some(*id), false),
            _ => {
                let index = data.items.iter().position(|row| row.as_ref().and_then(SidebarRow::key).as_ref() == Some(selected));
                (index.and_then(|index| data.groups.items.iter().find(|(_, items)| items.contains(&index)).map(|(&id, _)| id)), true)
            }
        };
        let Some(group) = group else { return };
        let mut ancestors = Vec::new();
        if let GroupId::TocEntry(target) = group {
            for (ordinal, (depth, _)) in book_content::toc_entries(entries).enumerate() {
                ancestors.truncate(depth);
                if ordinal == target {
                    break;
                }
                ancestors.push(GroupId::TocEntry(ordinal));
            }
        }
        if include_group {
            ancestors.push(group);
        }
        let collapsed = self.collapsed_mut();
        for id in ancestors {
            collapsed.remove(&id);
        }
    }
}

/// Unknown heights cannot locate an off-screen row by pixel offset. Anchor
/// directly to its index so reaching it never measures the intervening rows.
fn reveal_row(state: &ListState, row: usize) {
    let viewport = state.viewport_bounds();
    if state.bounds_for_item(row).is_some_and(|bounds| bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()) {
        return;
    }
    state.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.0) });
}

//! Fully resolved immutable page plans, cached for nearby pages. Moving a page
//! does not change its geometry; data, typography and viewport changes do.

use super::slots::Slots;
use std::collections::VecDeque;
use std::rc::Rc;

use gpui::{Pixels, Size, px, size};

use super::geometry::{self, AssignedRow, PageItem};
use super::{AssignmentDirection, PaginatorData, VisiblePage};

const CAPACITY: usize = 6;

#[derive(Clone)]
pub(super) struct LayoutKey {
    pub data: Rc<PaginatorData>,
    pub widths: Rc<Slots<Pixels>>,
    pub width: Pixels,
    pub height: Pixels,
    pub rem_size: Pixels,
    pub child_offset: usize,
    pub direction: AssignmentDirection,
    pub forced_page: Option<VisiblePage>,
}

impl LayoutKey {
    fn matches(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.data, &other.data)
            && Rc::ptr_eq(&self.widths, &other.widths)
            && self.width == other.width
            && self.height == other.height
            && self.rem_size == other.rem_size
            && self.child_offset == other.child_offset
            && self.direction == other.direction
            && self.forced_page == other.forced_page
    }
}

pub(super) struct PageLayout {
    pub key: LayoutKey,
    pub content_size: Size<Pixels>,
    pub rows: Vec<AssignedRow>,
    pub page: Option<VisiblePage>,
}

impl PageLayout {
    /// Resolve geometry once. Rendering, hit testing and transitions consume
    /// these same item bounds and page dimensions without measuring them again.
    fn new(key: LayoutKey) -> Self {
        let geometries = geometry::group_geometries(&key.data, key.width, key.rem_size);
        let mut rows = if let Some(page) = key.forced_page {
            geometry::forward_rows_in_range(&key.data, &key.widths, &geometries, page.first_child, page.last_child.saturating_add(1), key.rem_size)
        } else {
            geometry::page_rows(&key.data, &key.widths, &geometries, key.direction, key.child_offset, key.height, key.rem_size)
        };
        let page = rows.first().zip(rows.last()).and_then(|(first, last)| Some(VisiblePage { first_child: first.items.first()?.child_index, last_child: last.items.last()?.child_index }));
        let mut content_size = size(Pixels::ZERO, Pixels::ZERO);
        let mut previous_group = None;
        for row in &mut rows {
            if let Some(previous) = previous_group {
                content_size.height += geometry::gap_between(&key.data, previous, row.group_index);
            }
            row.height = row.height.min(key.height.max(px(1.0)));
            for item in &mut row.items {
                item.bounds.origin.y = content_size.height;
                item.bounds.size.height = if key.data.measured_heights.borrow().contains_key(&item.child_index) { row.height } else { item.bounds.size.height.min(row.height) };
                content_size.width = content_size.width.max(item.bounds.right());
            }
            content_size.height += row.height;
            previous_group = Some(row.group_index);
        }
        Self { key, content_size, rows, page }
    }

    pub fn items(&self) -> impl Iterator<Item = &PageItem> {
        self.rows.iter().flat_map(|row| &row.items)
    }
}

#[derive(Default)]
pub(super) struct LayoutCache {
    entries: VecDeque<Rc<PageLayout>>,
}

impl LayoutCache {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn resolve(&mut self, key: LayoutKey) -> Rc<PageLayout> {
        // A replacement data/typography snapshot supersedes every old plan;
        // do not retain book-render closures from previous listings.
        if self.entries.front().is_some_and(|layout| !Rc::ptr_eq(&layout.key.data, &key.data) || !Rc::ptr_eq(&layout.key.widths, &key.widths)) {
            self.entries.clear();
        }
        if let Some(index) = self.entries.iter().position(|layout| layout.key.matches(&key))
            && let Some(entry) = self.entries.remove(index)
        {
            self.entries.push_front(entry.clone());
            return entry;
        }
        let entry = Rc::new(PageLayout::new(key));
        self.entries.push_front(entry.clone());
        self.entries.truncate(CAPACITY);
        entry
    }
}

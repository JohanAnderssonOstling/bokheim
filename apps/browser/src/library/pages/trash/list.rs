//! Owned Trash items in display order, with indices for the current search.

use std::cmp::Reverse;

use gpui::{ScrollStrategy, UniformListScrollHandle};
use library_model::LibraryTrashView;

use super::TrashItem;

#[derive(Default)]
pub(super) struct TrashList {
    pub(super) items: Option<Vec<TrashItem>>,
    pub(super) visible: Vec<usize>,
    pub(super) state: UniformListScrollHandle,
}

impl TrashList {
    pub(super) fn items(&self) -> &[TrashItem] {
        self.items.as_deref().unwrap_or_default()
    }

    pub(super) fn visible_items(&self) -> impl Iterator<Item = &TrashItem> {
        self.visible.iter().map(|&index| &self.items()[index])
    }

    pub(super) fn install(&mut self, contents: LibraryTrashView, query: &str) {
        let mut items: Vec<_> = contents.folders.into_iter().map(TrashItem::Folder).chain(contents.books.into_iter().map(TrashItem::Book)).collect();
        items.sort_by_key(|item| Reverse(item.deleted_at()));
        if !self.items().iter().map(TrashItem::key).eq(items.iter().map(TrashItem::key)) {
            self.state.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        self.items = Some(items);
        self.filter(query);
    }

    pub(super) fn filter(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        let visible = self.items().iter().enumerate().filter_map(|(index, item)| (query.is_empty() || item.matches(&query)).then_some(index)).collect::<Vec<_>>();
        if visible != self.visible {
            self.state.scroll_to_item_strict(0, ScrollStrategy::Top);
            self.visible = visible;
        }
    }
}

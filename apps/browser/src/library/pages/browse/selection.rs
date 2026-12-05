//! One checked-item selection shared by cards, nested shelves and tables.
use std::{collections::HashSet, rc::Rc};

use gpui::{App, Context, Entity, Subscription, WeakEntity};
use library_model::{BrowseLocation, DirId};

use super::listing::{BrowseItem, BrowseItemKey, BrowseItems, BrowseListing, entry_key};
use crate::library::widgets::{Paginator, PaginatorEvent};

#[derive(Default)]
pub(super) struct BrowseSelection {
    /// Command targets survive the virtualization of their paginator.
    ids: HashSet<BrowseItemKey>,
    /// Only this paginator may mirror the selection; table checkboxes use IDs directly.
    owner: Option<(WeakEntity<Paginator>, BrowseLocation)>,
}

impl BrowseSelection {
    /// Keep a view's paginator in sync using its current installed snapshot.
    /// The subscription follows the containing view's lifetime.
    pub(super) fn track_paginator<T: 'static>(selection: &Entity<Self>, flow: &Entity<Paginator>, cx: &mut Context<T>, items: impl Fn(&T, &App) -> Rc<BrowseItems> + 'static) -> Subscription {
        let selection = selection.clone();
        cx.subscribe(flow, move |view, flow, event: &PaginatorEvent, cx| {
            if *event == PaginatorEvent::SelectionChanged {
                let items = items(view, cx);
                selection.update(cx, |selection, cx| selection.select_paginator(flow, &items, cx));
            }
            cx.notify();
        })
    }

    pub(super) fn listing_changed(&mut self, items: &BrowseItems, reset: bool, cx: &mut Context<Self>) {
        if reset {
            self.clear(cx);
            return;
        }
        let before = self.ids.len();
        let nested = self.owner.as_ref().filter(|(_, scope)| *scope != items.scope).map(|(_, scope)| items.entries_in(Some(*scope)).iter().map(entry_key).collect::<HashSet<_>>());
        self.ids.retain(|key| nested.as_ref().map_or_else(|| items.contains_key(&key.to_string().into()), |keys| keys.contains(key)));
        if self.ids.is_empty() {
            self.clear(cx);
        }
        if self.ids.len() != before {
            cx.notify();
        }
    }

    pub(super) fn select_paginator(&mut self, flow: Entity<Paginator>, items: &BrowseItems, cx: &mut Context<Self>) {
        if flow.read(cx).selection().is_empty() {
            if self.owns_paginator(&flow) {
                self.clear(cx);
            }
            return;
        }
        if !self.owns_paginator(&flow) {
            self.clear(cx);
        }
        let paginator = flow.read(cx);
        self.ids = paginator.selection().iter().filter_map(|&index| items.get(paginator.child_id(index)?).map(|item| item.key())).collect();
        self.owner = Some((flow.downgrade(), items.scope));
        cx.notify();
    }

    pub(super) fn restore_paginator(&mut self, flow: Entity<Paginator>, items: &BrowseItems, cx: &mut Context<Self>) {
        if self.owner.as_ref().is_some_and(|(_, selected)| *selected == items.scope) {
            let ids = self.ids.iter().map(|key| key.to_string().into()).collect::<Vec<_>>();
            flow.update(cx, |flow, cx| flow.select_ids(&ids, cx));
            self.select_paginator(flow, items, cx);
        }
    }

    pub(super) fn update_table_selection<R>(&mut self, update: impl FnOnce(&mut HashSet<BrowseItemKey>) -> R, cx: &mut Context<Self>) {
        let mut ids = if self.owner.is_none() { std::mem::take(&mut self.ids) } else { HashSet::new() };
        update(&mut ids);
        self.clear(cx);
        self.ids = ids;
        cx.notify();
    }

    pub(super) fn source(&self) -> Option<DirId> {
        self.owner.as_ref().and_then(|(_, scope)| scope.folder())
    }

    pub(super) fn owns_paginator(&self, flow: &Entity<Paginator>) -> bool {
        self.owner.as_ref().and_then(|(owner, _)| owner.upgrade()).as_ref() == Some(flow)
    }

    pub(super) fn items(&self, listing: &BrowseListing) -> Vec<BrowseItem> {
        let scope = self.owner.as_ref().map(|(_, scope)| *scope);
        let entries = listing.items.entries_in(scope);
        let source = self.source().or(listing.items.source());
        entries.iter().filter(|entry| self.ids.contains(&entry_key(entry))).map(|entry| BrowseItem::from_entry(entry, source)).collect()
    }

    pub(super) fn contains(&self, key: BrowseItemKey) -> bool {
        self.owner.is_none() && self.ids.contains(&key)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        let changed = !self.ids.is_empty() || self.owner.is_some();
        self.ids.clear();
        if let Some((flow, _)) = self.owner.take()
            && let Some(flow) = flow.upgrade()
        {
            flow.update(cx, |flow, cx| flow.clear_selection(cx));
        }
        if changed {
            cx.notify();
        }
    }
}

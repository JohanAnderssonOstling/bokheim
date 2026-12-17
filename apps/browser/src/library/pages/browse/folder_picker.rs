//! Pure folder destination selection for folder-scoped browse actions.

use ui_text::text;

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render, ScrollHandle, Window, px, rems};
use gpui_component::dialog::{CancelDialog, ConfirmDialog};
use gpui_component::list::{Cancel as CancelList, Confirm as ConfirmList, List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_component::{Disableable, Icon, IconName, IndexPath};
use library_model::{DirId, LibraryFolderDestination, ROOT_DIR_ID};
use ui_components as components;

use crate::NavigationKey;
use crate::library::widgets::CursorMove;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderPickerEvent {
    Cancelled,
    Selected(DirId),
}

/// Browses the folder tree from a current directory and returns one directory
/// ID. It deliberately has no knowledge of the action using that destination.
pub(crate) struct FolderPicker {
    destinations: Vec<LibraryFolderDestination>,
    lists: Vec<Entity<ListState<FolderColumn>>>,
    horizontal_scroll: ScrollHandle,
}

/// IDs from the first folder below Library through the selected folder.
fn selected_path_of(destinations: &[LibraryFolderDestination], selected_id: DirId) -> Vec<DirId> {
    let mut reversed = Vec::new();
    let mut cursor = selected_id;
    let mut visited = HashSet::new();
    while cursor != ROOT_DIR_ID && visited.insert(cursor) {
        let Some(destination) = destinations.iter().find(|destination| destination.id == cursor) else { break };
        reversed.push(cursor);
        let Some(parent_id) = destination.parent_id else { break };
        cursor = parent_id;
    }
    reversed.reverse();
    reversed
}

impl EventEmitter<FolderPickerEvent> for FolderPicker {}

struct FolderColumn {
    destinations: Vec<LibraryFolderDestination>,
}

impl ListDelegate for FolderColumn {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.destinations.len()
    }

    fn render_item(&mut self, index: IndexPath, window: &mut Window, _: &mut Context<ListState<Self>>) -> Option<Self::Item> {
        let destination = self.destinations.get(index.row)?;
        let label = components::row(components::SPACE_SM).child(Icon::new(IconName::Folder).flex_none()).child(components::single_line(destination.label.clone()));
        Some(ListItem::new(format!("folder-picker-{}", destination.id)).h(components::choice_row_height(window)).px(px(components::SPACE_MD)).py_0().text_size(rems(components::TEXT_SM)).child(label))
    }
}

impl Focusable for FolderPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.lists.iter().rev().find(|list| list.read(cx).selected_index().is_some()).unwrap_or(&self.lists[0]).focus_handle(cx)
    }
}

impl FolderPicker {
    pub(crate) fn new(current_dir: DirId, destinations: Vec<LibraryFolderDestination>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = selected_path_of(&destinations, current_dir);
        let mut picker = Self { destinations, lists: Vec::new(), horizontal_scroll: ScrollHandle::default() };
        let mut parent = None;
        for id in std::iter::once(ROOT_DIR_ID).chain(path) {
            picker.push_column(parent, Some(id), window, cx);
            parent = Some(id);
        }
        picker.push_column(parent, None, window, cx);
        picker.horizontal_scroll.scroll_to_item(picker.lists.iter().rposition(|list| list.read(cx).selected_index().is_some()).unwrap_or(0));
        picker
    }

    fn selected_id(&self, cx: &App) -> Option<DirId> {
        self.lists.iter().rev().find_map(|list| {
            let list = list.read(cx);
            list.selected_index().and_then(|index| list.delegate().destinations.get(index.row)).map(|destination| destination.id)
        })
    }

    fn select(&mut self, depth: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.lists.truncate(depth + 1);
        if let Some(id) = self.selected_id(cx) {
            self.push_column(Some(id), None, window, cx);
        }
        self.horizontal_scroll.scroll_to_item(depth);
        self.lists[depth].focus_handle(cx).focus(window, cx);
        window.refresh();
        cx.notify();
    }

    fn navigate_columns(&mut self, key: &NavigationKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(depth) = self.lists.iter().position(|list| list.focus_handle(cx).is_focused(window)) else { return cx.propagate() };
        match key {
            NavigationKey::Move(CursorMove::Left) if depth > 0 => self.select(depth - 1, window, cx),
            NavigationKey::Move(CursorMove::Right) if depth + 1 < self.lists.len() => {
                self.lists[depth + 1].update(cx, |list, cx| {
                    list.set_selected_index(Some(IndexPath::new(0)), window, cx);
                    list.scroll_to_selected_item(window, cx);
                });
                self.select(depth + 1, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    fn push_column(&mut self, parent: Option<DirId>, selected: Option<DirId>, window: &mut Window, cx: &mut Context<Self>) {
        let destinations = self.destinations.iter().filter(|destination| parent.map_or(destination.id == ROOT_DIR_ID, |parent| destination.parent_id == Some(parent))).cloned().collect::<Vec<_>>();
        if parent.is_some() && destinations.is_empty() {
            return;
        }
        let list = cx.new(|cx| {
            let index = destinations.iter().position(|destination| Some(destination.id) == selected).map(IndexPath::new);
            let mut list = ListState::new(FolderColumn { destinations }, window, cx).loop_selection(false).tab_stop(true);
            list.set_selected_index(index, window, cx);
            list.scroll_to_selected_item(window, cx);
            list
        });
        let depth = self.lists.len();
        cx.subscribe_in(&list, window, move |picker, list, event, window, cx| {
            if picker.lists.get(depth) == Some(list) && matches!(event, ListEvent::Select(_) | ListEvent::Confirm(_)) {
                picker.select(depth, window, cx);
            }
        })
        .detach();
        self.lists.push(list);
    }

    fn confirm(&self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id(cx) else { return };
        cx.emit(FolderPickerEvent::Selected(id));
        cx.stop_propagation();
    }

    fn cancel(&self, cx: &mut Context<Self>) {
        cx.emit(FolderPickerEvent::Cancelled);
        cx.stop_propagation();
    }
}

impl Render for FolderPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let columns = self.lists.iter().enumerate().map(|(depth, list)| components::folder_picker_column(depth, List::new(list).h_auto().min_h_0().max_h(rems(components::NAVIGATION_MODAL_MAX_HEIGHT_REM)))).collect::<Vec<_>>();

        let can_select = self.selected_id(cx).is_some();
        let actions = [
            components::dialog_cancel_button("cancel-folder-picker", text!(common::cancel)).on_click(cx.listener(|picker, _, _, cx| picker.cancel(cx))),
            components::dialog_confirm_button("confirm-folder-picker", text!(browse::choose), Some("enter")).disabled(!can_select).on_click(cx.listener(|picker, _, _, cx| picker.confirm(cx))),
        ];
        components::folder_picker_panel(columns, actions, &self.horizontal_scroll, window, theme)
            .key_context("Dialog NavigationKeys")
            .on_action(cx.listener(Self::navigate_columns))
            .capture_action(cx.listener(|picker, _: &ConfirmList, _, cx| picker.confirm(cx)))
            .capture_action(cx.listener(|picker, _: &CancelList, _, cx| picker.cancel(cx)))
            .on_action(cx.listener(|picker, _: &ConfirmDialog, _, cx| picker.confirm(cx)))
            .on_action(cx.listener(|picker, _: &CancelDialog, _, cx| picker.cancel(cx)))
            .on_key_down(|_, _, cx| cx.stop_propagation())
    }
}

//! Pure folder destination selection for folder-scoped browse actions.

use ui_text::text;

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{Context, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Window};
use gpui_component::{Disableable, Icon, IconName};
use gpui_component::dialog::CancelDialog;
use library_model::{DirId, LibraryFolderDestination, ROOT_DIR_ID};
use ui_components as components;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderPickerEvent {
    Cancelled,
    Selected(DirId),
}

/// Browses the folder tree from a current directory and returns one directory
/// ID. It deliberately has no knowledge of the action using that destination.
pub(crate) struct FolderPicker {
    destinations: Vec<LibraryFolderDestination>,
    selected_id: DirId,
    /// The picker holds the keyboard for as long as it is up: it is a modal,
    /// and the page behind it must not act on keys aimed at this.
    focus: FocusHandle,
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

impl Focusable for FolderPicker {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FolderPicker {
    pub(crate) fn new(current_dir: DirId, destinations: Vec<LibraryFolderDestination>, cx: &mut Context<Self>) -> Self {
        let selected_id = if destinations.iter().any(|destination| destination.id == current_dir) { current_dir } else { ROOT_DIR_ID };
        Self { destinations, selected_id, focus: cx.focus_handle() }
    }

    fn children_of(&self, parent_id: DirId) -> impl Iterator<Item = &LibraryFolderDestination> {
        self.destinations.iter().filter(move |destination| destination.parent_id == Some(parent_id))
    }

    fn select(&mut self, id: DirId, cx: &mut Context<Self>) {
        if self.selected_id == id {
            return;
        }
        self.selected_id = id;
        cx.notify();
    }

    fn destination(&self, id: DirId) -> Option<&LibraryFolderDestination> {
        self.destinations.iter().find(|destination| destination.id == id)
    }

    /// One column per level, from Library down to the children of the selection.
    fn columns(&self, selected_path: &[DirId]) -> Vec<Vec<&LibraryFolderDestination>> {
        let root = self.destination(ROOT_DIR_ID).map(|root| vec![root]);
        let children = std::iter::once(ROOT_DIR_ID).chain(selected_path.iter().copied()).map(|parent| self.children_of(parent).collect::<Vec<_>>()).take_while(|children| !children.is_empty());
        root.into_iter().chain(children).collect()
    }

    fn confirm(&self, cx: &mut Context<Self>) {
        let Some(destination) = self.destination(self.selected_id) else { return };
        cx.emit(FolderPickerEvent::Selected(destination.id));
    }

    fn cancel(&self, cx: &mut Context<Self>) {
        cx.emit(FolderPickerEvent::Cancelled);
    }
}

impl Render for FolderPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let selected_path = selected_path_of(&self.destinations, self.selected_id);
        let columns = self.columns(&selected_path);
        let rows = columns.iter().map(|destinations| destinations.len()).max().unwrap_or(0);
        let columns = columns
            .into_iter()
            .enumerate()
            .map(|(depth, destinations)| {
                let choices = destinations.into_iter().map(|destination| {
                    let destination_id = destination.id;
                    let label = components::row(components::SPACE_SM).child(Icon::new(IconName::Folder).flex_none()).child(components::single_line(destination.label.clone()));
                    components::choice_row_button(format!("folder-picker-{destination_id}"), label, destination_id == self.selected_id, theme)
                        .on_click(cx.listener(move |picker, _, _, cx| picker.select(destination_id, cx)))
                });
                components::folder_picker_column(depth, choices, theme)
            })
            .collect::<Vec<_>>();

        let can_select = self.destination(self.selected_id).is_some();
        // Sized to its content rather than stretched full-height: the picker
        // is a handful of folder columns, not a page, and a nearly-empty
        // library left it a mostly-blank pane. Capped the way the library
        // switcher's own growing list is, so a deep tree still scrolls
        // instead of pushing the dialog off the window.
        let actions = [
            components::dialog_cancel_button("cancel-folder-picker", text!(common::cancel)).on_click(cx.listener(|picker, _, _, cx| picker.cancel(cx))),
            components::dialog_confirm_button("confirm-folder-picker", text!(browse::choose), None).disabled(!can_select).on_click(cx.listener(|picker, _, _, cx| picker.confirm(cx))),
        ];
        components::folder_picker_panel(rows, columns, actions, window, theme).track_focus(&self.focus).key_context("Dialog").on_action(cx.listener(|picker, _: &CancelDialog, _, cx| picker.cancel(cx))).on_key_down(|_, _, cx| cx.stop_propagation())
    }
}

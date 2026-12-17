//! Library commands and dialogs shared by browsing, Settings, and the switcher.

use gpui::{Context, DismissEvent, Div, EventEmitter, Focusable, InteractiveElement as _, Render, Window};
use gpui_component::dialog::{CancelDialog, ConfirmDialog};

#[cfg(not(target_arch = "wasm32"))]
mod annotation_export;
mod book;
pub(crate) mod book_actions;
pub(crate) use book_actions::{BookCommands, add_catalog_books};
mod downloads;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use annotation_export::open_annotation_export;
pub(crate) use downloads::{can_download, library_book_menu};

/// Library dialogs decide when pending writes allow them to close.
pub(crate) trait LibraryOperationDialog: Render + Focusable + EventEmitter<DismissEvent> {
    fn dismiss(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }
}

/// Operation views share native dialog actions while retaining their library-owned lifetime.
fn operation_panel<T: LibraryOperationDialog>(view: &T, panel: Div, confirm: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static, cx: &Context<T>) -> Div {
    panel
        .track_focus(&view.focus_handle(cx))
        .key_context("Dialog")
        .on_action(cx.listener(move |view, _: &ConfirmDialog, window, cx| {
            confirm(view, window, cx);
            cx.stop_propagation();
        }))
        .on_action(cx.listener(|view, _: &CancelDialog, window, cx| {
            view.dismiss(window, cx);
            cx.stop_propagation();
        }))
}

//! Shared browser presentation and interaction helpers.

mod format;
mod name_entry;
mod notifications;

pub(crate) use format::{download_byte_progress, format_storage_bytes, selection_count, spoken_duration};
pub(crate) use name_entry::NameEntry;
pub(crate) use notifications::{notify_info, notify_undoable, notify_warning};
pub(crate) use ui_components::{book_transfer_error_message, notify_error};

use gpui::{App, Window};

/// Popup dismissal restores focus in a deferred callback; wait through it
/// before a new modal claims focus.
pub(crate) fn after_menu_dismiss(window: &mut Window, cx: &mut App, action: impl FnOnce(&mut Window, &mut App) + 'static) {
    window.defer(cx, move |window, cx| window.defer(cx, action));
}

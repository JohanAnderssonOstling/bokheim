//! Presentation of backend book commands, shared by overlays and selections.

use ui_text::text;

use ui_components::user_facing_error;

use gpui::{App, Window};
use library_backend::LibraryError;
use library_model::{BookCardRow, BookLocator, LibraryId};

use crate::ui::notify_error;

pub(crate) use library_backend::client::organization::BookCommand;

pub(crate) fn report_book_failure(command: BookCommand, error: LibraryError, book_count: usize, window: &mut Window, cx: &mut App) {
    let (id, prefix) = match command {
        BookCommand::RemoveFromFolder(_) => ("book-remove-error", text!(browse::could_not_remove_book_from_folder)),
        BookCommand::Trash if book_count == 1 => ("book-trash-error", text!(browse::could_not_move_book_to_trash)),
        BookCommand::Trash => ("book-trash-error", text!(browse::could_not_move_selected_books_to_trash)),
        BookCommand::RemoveDownload => ("book-evict-error", text!(browse::could_not_remove_download)),
        BookCommand::SetRead(true) => ("book-read-error", text!(browse::could_not_mark_the_book_read)),
        BookCommand::SetRead(false) => ("book-read-error", text!(browse::could_not_mark_the_book_unread)),
    };
    notify_error(id, format!(text!(browse::recovery_with_detail), user_facing_error(&error, ""), prefix = prefix), window, cx);
}

pub(crate) fn open_book_windows(library_id: LibraryId, books: &[BookCardRow], window: &mut Window, cx: &mut App) {
    for book in books {
        if let Some(hash) = book.library_file() {
            let target = crate::NewWindowTarget::Book { locator: BookLocator::new(library_id, hash), title: book.title.clone() };
            window.dispatch_action(Box::new(crate::OpenInNewWindow(target)), cx);
        }
    }
}

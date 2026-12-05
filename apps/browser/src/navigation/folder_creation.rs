//! Picker adaptation and presentation for backend folder import review.
use ui_text::text;

use gpui::SelectedDirectory;
use library_model::FolderImportEstimate;

/// Filters selected trees and estimates provider files without consuming their
/// one-shot readers. Path-backed roots are estimated separately by the backend.
pub(super) fn prepare_selected_folders(directories: &mut [SelectedDirectory]) -> FolderImportEstimate {
    let mut review = FolderImportEstimate::default();
    for directory in directories.iter_mut().filter(|directory| directory.local_path.is_none()) {
        directory.directories.retain(|path| FolderImportEstimate::directory(path));
        directory.files.retain(|file| review.file(&file.path, file.size_bytes));
    }
    review
}

pub(super) fn estimate_label(FolderImportEstimate { books, bytes, unavailable }: FolderImportEstimate) -> String {
    if unavailable > 0 && bytes == 0 {
        return format!(text!(browse::eligible_books_size_unavailable), books = books);
    }
    format!(
        text!(browse::eligible_books),
        if unavailable > 0 { text!(browse::at_least) } else { text!(browse::estimated) },
        crate::ui::format_storage_bytes(bytes),
        if unavailable > 0 { format!(text!(browse::entries_could_not_be_checked), unavailable = unavailable) } else { String::new() },
        books = books
    )
}

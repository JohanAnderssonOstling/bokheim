//! Stored navigation documents: reads and complete replacement.

use content_address::BookId;
use include_sqlite_sql::include_sql;

use library_model::BookTocEntry;
use book_model::BookLocation;

include_sql!("src/books/sql/toc.sql");

/// The title of one entry in a stored tree. The target is the identity; the
/// wording comes from whatever navigation document is stored now.
pub fn entry_title(entries: &[BookTocEntry], target: &BookLocation) -> Option<String> {
    for entry in entries {
        if &entry.target == target {
            return Some(entry.title.clone());
        }
        if let Some(found) = entry_title(&entry.children, target) {
            return Some(found);
        }
    }
    None
}

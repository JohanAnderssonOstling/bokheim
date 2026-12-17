//! Bringing books into a library: dropped files and folders placed on disk
//! and imported in place, files a caller already stored, and browser
//! selected folders. Native imports finish file operations, then use the
//! same discovery, inspection, and registration as filesystem scans.

pub(crate) use crate::library::LibraryResources;

mod catalog;
mod completion;
pub(crate) use completion::{ReaderStatePreparation, prepare_reader_state};
#[cfg(not(target_arch = "wasm32"))]
mod filesystem_import;
#[cfg(not(target_arch = "wasm32"))]
pub mod foliate;
mod import;
#[cfg(not(target_arch = "wasm32"))]
mod import_native;
mod import_status;
#[cfg(not(target_arch = "wasm32"))]
pub mod reader_import;
#[cfg(not(target_arch = "wasm32"))]
pub mod readest;
#[cfg(target_arch = "wasm32")]
mod selected;
#[cfg(not(target_arch = "wasm32"))]
mod transfer;

pub use import_status::{ImportFailure, ImportFailureKind};

#[cfg(not(target_arch = "wasm32"))]
pub use client_platform_native::filesystem::{ImportReader as DirectoryImportReader, ImportReaderFuture as DirectoryImportReaderFuture, ImportSource};
#[cfg(target_arch = "wasm32")]
pub use client_platform_web::transport::import_io::{ImportReader as DirectoryImportReader, ImportReaderFuture as DirectoryImportReaderFuture, ImportSource};

#[derive(Debug)]
pub struct BookImportResult {
    pub book_id: content_address::BookId,
    pub warnings: Vec<String>,
}

impl LibraryResources {
    pub(crate) fn report_importing(&self, name: &str) {
        crate::library::import::operation::import_progress()(library_model::ImportProgress::Importing { name: name.to_owned() });
    }
}

/// A selected directory tree whose files can be opened one at a time while
/// the backend imports them.
pub struct DirectoryImport {
    pub name: String,
    pub directories: Vec<Vec<String>>,
    pub files: Vec<DirectoryImportFile>,
}

/// A source capability and its path within the selected tree.
pub struct DirectoryImportFile {
    pub path: Vec<String>,
    pub source: ImportSource,
}

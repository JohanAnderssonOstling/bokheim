//! Review selected folder metadata without opening one-shot file sources.
use book_model::BookFormat;

/// Why a file in the library folder could not be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedFileReason {
    /// The file was read but is not a usable book.
    Unreadable,
    /// The device does not allow reading the file.
    PermissionDenied,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FolderImportEstimate {
    pub books: u64,
    pub bytes: u64,
    pub unavailable: u64,
}

impl FolderImportEstimate {
    pub fn directory(path: &[String]) -> bool {
        !path.iter().any(|part| part.starts_with('.'))
    }

    /// Record an eligible file and return whether it belongs in the import.
    pub fn file(&mut self, path: &[String], size_bytes: Option<u64>) -> bool {
        if !Self::directory(path) || path.last().and_then(|name| BookFormat::from_file_name(name)).is_none() || size_bytes == Some(0) {
            return false;
        }
        self.books += 1;
        match size_bytes {
            Some(size) => self.bytes = self.bytes.saturating_add(size),
            None => self.unavailable += 1,
        }
        true
    }
}

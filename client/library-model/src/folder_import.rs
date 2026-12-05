//! Review selected folder metadata without opening one-shot file sources.
use book_model::BookFormat;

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

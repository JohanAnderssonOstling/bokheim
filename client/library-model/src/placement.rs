//! Shared physical placement, upload intent, and validated library-relative paths.

use content_address::{BookId, ContentHash};
use std::fmt;
use std::io;

/// A checksum for one observed file revision. Verification must compare the
/// current open file's fingerprint before it reuses this checksum.
#[derive(Clone, Copy, Debug)]
pub struct CopiedFileContent {
    pub checksum: ContentHash,
    pub fingerprint: u64,
}

/// Verified content supplied by inspection or a completed file transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedBookContent {
    File(ContentHash),
    /// MP3 tracks and sidecars, with a byte checksum when a ZIP is available.
    Audiobook {
        content_hash: ContentHash,
        archive_checksum: Option<ContentHash>,
    },
}

impl ObservedBookContent {
    pub fn byte_checksum(self) -> Option<ContentHash> {
        match self {
            Self::File(checksum) => Some(checksum),
            Self::Audiobook { archive_checksum, .. } => archive_checksum,
        }
    }
}

/// Verified byte and recording revisions supplied by the library database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookContent {
    pub checksums: Vec<ContentHash>,
    pub recordings: Vec<ContentHash>,
}

impl BookContent {
    /// A frozen transfer must use its exact byte revision.
    pub fn for_transfer(&self, checksum: Option<ContentHash>) -> Self {
        checksum.map_or_else(|| self.clone(), |checksum| Self { checksums: vec![checksum], recordings: Vec::new() })
    }
}

/// A native path relative to the library folder, or a browser OPFS file path.
/// Paths start with "/" and cannot contain traversal.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelativeBookPath(String);

fn invalid_relative_path(kind: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{kind} path must be a non-empty library-relative path without traversal"))
}

impl RelativeBookPath {
    pub fn parse(value: &str) -> io::Result<Self> {
        Self::validate(value)?;
        let relative = value.strip_prefix('/').unwrap_or(value);
        Ok(Self(format!("/{relative}")))
    }
    /// Check a stored path without allocating a normalized path value.
    pub fn validate(value: &str) -> io::Result<()> {
        if value.is_empty() || value.contains(['\\', ':']) || value.chars().any(char::is_control) {
            return Err(invalid_relative_path("book"));
        }
        let relative = value.strip_prefix('/').unwrap_or(value);
        if relative.is_empty() || relative.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(invalid_relative_path("book"));
        }
        Ok(())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn file_name(&self) -> &str {
        self.0.rsplit_once('/').map_or(self.0.as_str(), |(_, name)| name)
    }
    /// A path inside this one, such as an MP3 folder's track.
    pub fn join(&self, relative: &str) -> io::Result<Self> {
        Self::parse(&format!("{}/{relative}", self.0))
    }
    /// The sibling path named `name`.
    pub fn with_file_name(&self, name: &str) -> io::Result<Self> {
        let parent = self.0.rsplit_once('/').map_or("", |(parent, _)| parent);
        Self::parse(&format!("{parent}/{name}"))
    }
}
impl fmt::Display for RelativeBookPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BookPlacement {
    pub book_id: BookId,
    pub rel_path: RelativeBookPath,
}
impl BookPlacement {
    pub const fn new(book_id: BookId, rel_path: RelativeBookPath) -> Self {
        Self { book_id, rel_path }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CloudQuotaBook {
    pub book_id: BookId,
    pub byte_checksum: Option<ContentHash>,
    pub size_bytes: u64,
    pub server_has_book: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BookUploadIntent {
    pub byte_checksum: Option<ContentHash>,
    pub id: i64,
    pub book_id: BookId,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelativeDirPath(String);

impl RelativeDirPath {
    pub fn parse(value: &str) -> io::Result<Self> {
        if value.is_empty() || value.contains(['\\', ':']) || value.chars().any(char::is_control) {
            return Err(invalid_relative_path("directory"));
        }
        let relative = value.strip_prefix('/').unwrap_or(value);
        if relative.is_empty() || relative.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(invalid_relative_path("directory"));
        }
        Ok(Self(relative.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn from_components<'a>(components: impl IntoIterator<Item = &'a str>) -> io::Result<Self> {
        Self::parse(&components.into_iter().collect::<Vec<_>>().join("/"))
    }
    pub fn join_file(&self, file_name: &str) -> io::Result<RelativeBookPath> {
        RelativeBookPath::parse(&format!("{}/{}", self.0, file_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_reject_windows_prefixes_and_alternate_streams() {
        for path in ["C:/outside/book.epub", "/C:/outside/book.epub", "C:book.epub", "Shelf/book.epub:stream", "Shelf/C:/book.epub", "//server/share/book.epub", r"\\server\share\book.epub", r"\\?\C:\book.epub"] {
            assert!(RelativeBookPath::parse(path).is_err(), "accepted book path: {path}");
            assert!(RelativeDirPath::parse(path).is_err(), "accepted directory path: {path}");
        }
    }

    #[test]
    fn relative_paths_reject_escape_and_normalize_valid_inputs() {
        assert_eq!(RelativeBookPath::parse("Shelf/book.epub").unwrap().as_str(), "/Shelf/book.epub");
        assert!(RelativeBookPath::parse("../book.epub").is_err());
        assert!(RelativeBookPath::parse("/Shelf/../book.epub").is_err());
        assert!(RelativeBookPath::parse("").is_err());
        assert!(RelativeBookPath::parse("Shelf//book.epub").is_err());
        assert!(RelativeBookPath::parse("Shelf/./book.epub").is_err());
        assert!(RelativeBookPath::parse("Shelf/book.epub/").is_err());
        assert!(RelativeBookPath::parse("Shelf\\book.epub").is_err());
        let path = RelativeBookPath::parse("/Shelf/book.epub").unwrap();
        assert_eq!(path.file_name(), "book.epub");
        assert_eq!(path.with_file_name("book (2).epub").unwrap().as_str(), "/Shelf/book (2).epub");
        assert_eq!(RelativeBookPath::parse("book.epub").unwrap().with_file_name("other.epub").unwrap().as_str(), "/other.epub");
        assert!(path.with_file_name("../escape.epub").is_err());
        assert_eq!(RelativeBookPath::parse("Story").unwrap().join("Disc 1/01.mp3").unwrap().as_str(), "/Story/Disc 1/01.mp3");
        assert!(RelativeBookPath::parse("Story").unwrap().join("../01.mp3").is_err());

        assert_eq!(RelativeDirPath::parse("Shelf/Series").unwrap().as_str(), "Shelf/Series");
        assert_eq!(RelativeDirPath::parse("/Shelf/Series").unwrap().as_str(), "Shelf/Series");
        assert!(RelativeDirPath::parse("../Shelf").is_err());
        assert!(RelativeDirPath::parse("Shelf/../Series").is_err());
        assert!(RelativeDirPath::parse("").is_err());
    }
}

/// The resulting file location and fingerprint after staged bytes are published.
#[derive(Clone, Debug)]
pub struct PublishedStagedBook {
    /// Observed bytes on disk, independent of canonical archive/transfer size.
    pub physical_size_bytes: Option<u64>,
    pub name: String,
    /// A native library path or the browser's physical file name.
    pub relative_path: String,
    pub published: bool,
    pub fingerprint: Option<u64>,
}

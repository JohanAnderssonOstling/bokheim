//! The catalog of hosted books and external source entries. The host stores the snapshot the signed update
//! manifest names and activates it once per process. A changed snapshot or
//! taxonomy rebuilds its browse projection one record at a time.
//! Browse queries read a persisted SQLite projection. Full records are assembled
//! only for a requested book. Chapters come from the added book's own files.
use crate::DatabaseError;
use book_model::{BookFormat, BookRecord, BookTocEntry};
use content_address::ContentHash;
use library_model::CardKey;
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::Path;

mod storage;
pub use storage::{activate, activate_path, audiobook_candidates, audiobook_url, contains, entry};
pub(crate) use storage::{browse_row, read, read_snapshot};

/// Only identical hosted bytes of the same format supply an import answer.
/// Source-linked entries have catalog identities rather than content hashes.
pub fn import_record(hash: ContentHash, format: BookFormat) -> Result<Option<BookRecord>, DatabaseError> {
    Ok(entry(CardKey(*hash.as_bytes()))?.filter(|book| book.hash == Some(hash) && book.format() == format).map(|book| book.record))
}

/// The latest catalog snapshot layout.
pub const FORMAT_VERSION: u32 = 13;

/// One catalog book, with what browsing filters, sorts and shows, and the
/// record a library adding it records as its enrichment answer.
pub struct CatalogBook {
    pub hash: Option<ContentHash>,
    pub key: CardKey,
    pub external_url: Option<String>,
    /// An external audiobook's archive on its source, which adding the
    /// entry downloads into the library.
    pub download_url: Option<String>,
    /// Source media format, independent of hosting or download permissions.
    pub file_format: BookFormat,
    /// Total recording time advertised by the source, when available.
    pub audiobook_duration_ms: Option<u64>,
    /// Acquisition sources retained by the snapshot, including every source
    /// credited for a hosted file shared by several catalogs.
    pub sources: Vec<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub author: String,
    pub search_title: String,
    pub search_author: String,
    /// Base language codes, as library books store them.
    pub languages: Vec<String>,
    /// The taxonomy concepts its subject codes project to.
    pub concepts: Vec<i64>,
    pub record: BookRecord,
    /// Catalog navigation is empty; chapters are inspected from added files.
    pub toc: Vec<BookTocEntry>,
}

impl CatalogBook {
    pub(crate) fn source_priority(&self) -> u8 {
        self.sources.iter().map(|source| source_priority(source)).min().unwrap_or_else(|| source_priority(""))
    }

    pub fn format(&self) -> BookFormat {
        self.file_format
    }

    /// The current audio downloader accepts ZIPs of MP3 chapters only.
    pub fn audiobook_download_url(&self) -> Option<&str> {
        self.download_url.as_deref().filter(|_| self.file_format == BookFormat::Mp3Folder)
    }
}

fn source_priority(source: &str) -> u8 {
    metadata_contract::catalog::source_priority(if source == "gutenberg.org" { "loyalbooks.com" } else { source })
}

fn read_sources(db: &Connection) -> Result<HashMap<[u8; 32], Vec<String>>, DatabaseError> {
    let mut sources = HashMap::<[u8; 32], Vec<String>>::new();
    visit_sources(db, None, |key, source| sources.entry(key).or_default().push(source))?;
    Ok(sources)
}

fn read_sources_for(db: &Connection, key: &[u8; 32]) -> Result<Vec<String>, DatabaseError> {
    let mut sources = Vec::new();
    visit_sources(db, Some(key), |_, source| sources.push(source))?;
    Ok(sources)
}

fn visit_sources(db: &Connection, key: Option<&[u8; 32]>, mut receive: impl FnMut([u8; 32], String)) -> Result<(), DatabaseError> {
    let book_filter = if key.is_some() { "book.key=?1" } else { "?1 IS NULL" };
    let external_filter = if key.is_some() { "entry_key=?1" } else { "?1 IS NULL" };
    let mut statement = db.prepare_cached(&format!("SELECT book.key,name FROM book_source credit JOIN book ON book.row_id=credit.book_row_id JOIN source ON source.id=credit.source_id WHERE {book_filter}
        UNION SELECT entry_key,name FROM external_book JOIN source ON source.id=external_book.source_id WHERE {external_filter}
        UNION SELECT book.key,source.name FROM source_entry_source credit JOIN source_entry entry USING(source_id,entry_id) JOIN book ON book.row_id=entry.hosted_row_id JOIN source ON source.id=credit.original_source_id WHERE {book_filter}
        UNION SELECT book.key,source.name FROM source_entry_source credit JOIN source_entry entry USING(source_id,entry_id) JOIN book ON book.row_id=entry.external_row_id JOIN source ON source.id=credit.original_source_id WHERE {book_filter}
        ORDER BY 1,2"))?;
    for row in statement.query_map([key.map(|key| key.as_slice())], |row| Ok((row.get::<_, [u8; 32]>(0)?, row.get::<_, String>(1)?)))? {
        let (identity, source) = row?;
        receive(identity, source);
    }
    Ok(())
}

/// Installs a verified snapshot and its browse tables atomically in the same
/// database. Preparation runs without the active catalog lock; publication
/// holds it only while SQLite copies the prepared pages into the active file.
pub fn store(image: &[u8], path: &Path, expected: (u64, u32)) -> Result<(), DatabaseError> {
    let mut source = Connection::open_in_memory()?;
    source.deserialize_read_exact("main", image, image.len(), true)?;
    if expected.1 != FORMAT_VERSION {
        return Err(DatabaseError::from("unsupported catalog snapshot format"));
    }
    if release(&source)? != expected {
        return Err(DatabaseError::from("catalog release differs from the signed manifest"));
    }
    storage::store_snapshot(&source, path)
}

/// A catalog may arrive before its required taxonomy. Retain it without changing live rows.
pub fn stage(image: &[u8], path: &Path, expected: (u64, u32)) -> Result<bool, DatabaseError> {
    let mut source = Connection::open_in_memory()?;
    source.deserialize_read_exact("main", image, image.len(), true)?;
    if release(&source)? != expected || expected.1 != FORMAT_VERSION {
        return Err(DatabaseError::from("catalog differs from the signed release"));
    }
    storage::stage_snapshot(&source, path)?;
    storage::apply_pending(path)
}

pub fn apply_pending(path: &Path) -> Result<bool, DatabaseError> {
    storage::apply_pending(path)
}

fn release(db: &Connection) -> rusqlite::Result<(u64, u32)> {
    db.query_row("SELECT release_id, format_version FROM snapshot WHERE singleton=1", [], |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)))
}

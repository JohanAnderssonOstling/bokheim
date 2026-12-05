//! Local import commits: inspection projections, placements, observations.

use crate::SqlParam;
use crate::contributors::{ContributorNameMatcher, ContributorResolver, resolve_credits};
use crate::placements::directory_relative_path;
use crate::query_methods::first_column;
use crate::shared_sql::SharedSql;
use crate::sync::apply::registers::record_local;
use crate::sync::{normalized_description, toc_entry_count, unix_millis};
use crate::transactions::WriteTransaction;
use crate::transfer::BookTransferState;
use crate::{Database, DatabaseError};
use book_inspection_contract::{InspectedBook, PdfSourceIdentity};
use content_address::ContentHash;
use include_sqlite_sql::include_sql;
use library_model::PublishedStagedBook;

// ---- commit ----
// Import commits share transaction-scoped identity and projection primitives.
//
// The backend orchestrates everything outside storage: validation, staging,
// inspection, leases, filesystem book, and thumbnail/file existence
// checks arrive as plain data. This method verifies the destination, records
// the inspection projection, the placement, and the book observation
// atomically. Shared write helpers use the caller-owned transaction.
use crate::books::audiobook::navigation_from_chapters;

include_sql!("src/import/sql/import_commit.sql");
use book_model::{AudiobookTrackIndex, BookFormat, BookRecord, BookTocDocument};
use content_address::BookId;
use library_model::DirId;
use library_replica::{BookAddition, BookFacts, LibraryStateEntry};
use std::collections::HashMap;

/// A verified book and its published placement, shared by imports and scans.
/// The caller resolves thumbnail requirements and paths needing restoration.
#[derive(Clone, Debug)]
pub struct ImportCommit {
    pub source_identity: Option<PdfSourceIdentity>,
    pub byte_checksum: Option<ContentHash>,
    /// Recording identity; never used as an expected transfer-byte checksum.
    pub audiobook_content_hash: Option<ContentHash>,
    pub parent_id: DirId,
    pub format: BookFormat,
    pub book_id: BookId,
    pub size_bytes: u64,
    pub inspection_version: i64,
    pub inspection: Option<InspectedBook>,
    /// Filesystem book outcome, recorded verbatim.
    pub published: PublishedStagedBook,
    pub request_thumbnail: bool,
    pub restore_paths: Vec<String>,
}

impl ImportCommit {
    /// Normalize inspection against the resolved identity before taking the writer.
    pub(crate) fn prepare_inspection(&mut self) -> Result<Option<BookAddition>, DatabaseError> {
        let Some(mut inspection) = self.inspection.take() else { return Ok(None) };
        let book_id = &self.book_id;
        let format = self.format;
        if let Some(pdf) = &mut inspection.pdf {
            pdf.book_id = *book_id;
        }
        let InspectedBook { mut metadata, pdf, mut audiobook, toc } = inspection;
        metadata.description = normalized_description(&metadata.description);
        // Empty navigation still records that inspection found no entries.
        let navigation = if let Some(audio) = &mut audiobook {
            i64::try_from(audio.lookup.duration_ms).map_err(|_| DatabaseError::from("audiobook duration exceeds SQLite integer range"))?;
            Some(BookTocDocument {
                entries: navigation_from_chapters(&audio.lookup.chapters),
                duration_ms: Some(audio.lookup.duration_ms),
                tracks: (!audio.tracks.is_empty()).then(|| AudiobookTrackIndex { book_id: *book_id, items: std::mem::take(&mut audio.tracks) }),
            })
        } else {
            match format {
                BookFormat::Epub | BookFormat::Mobi | BookFormat::Pdf | BookFormat::Fb2 | BookFormat::Cbz => Some(BookTocDocument::entries(toc)),
                BookFormat::M4b | BookFormat::Mp3Folder => None,
            }
        };
        if let Some(navigation) = &navigation {
            i64::try_from(toc_entry_count(&navigation.entries)).map_err(|_| DatabaseError::from("table of contents entry count exceeds SQLite integer range"))?;
        }
        if pdf.as_ref().is_some_and(|pdf| !pdf.valid_for(&book_id)) {
            return Err(DatabaseError::from("PDF ingestion content hash or metadata is invalid"));
        }
        let recording = audiobook.map(|audio| audio.lookup);
        Ok(Some(BookAddition { facts: BookFacts { added_at: u64::try_from(unix_millis()?)?, format }, record: metadata, navigation, recording, pdf, enrichment: None }))
    }
}

impl Database {
    /// Whether a book already has an inspection projection at this exact
    /// format and inspection version, so the caller can skip re-inspecting it.
    pub fn has_import_inspection(&self, hash: &BookId, format: BookFormat, inspection_version: i64) -> Result<bool, DatabaseError> {
        Ok(self.connection.has_import_inspection_select(hash, format as i64, inspection_version, |row| row.get(0))?)
    }

    /// Save matching catalog metadata before the imported draft can be enriched.
    pub fn commit_import(&self, mut import: ImportCommit, matcher: Option<ContributorNameMatcher>, catalog_record: Option<BookRecord>) -> Result<bool, DatabaseError> {
        let book_id = import.book_id;
        // Pure CPU work (normalization, navigation, PDF validation) runs before
        // reserving the writer. The commit helper validates destination liveness
        // inside the transaction: another connection may delete it meanwhile.
        let prepared = import.prepare_inspection()?;
        self.write(|tx| {
            tx.pragma_update(None, "defer_foreign_keys", "ON")?;
            let current = first_column::<i64>(|read| tx.shared_scanner_sequence(read))?.unwrap_or_default();
            let scan_id = current.checked_add(1).ok_or_else(|| DatabaseError::from("scan sequence overflow"))?;
            tx.scan_seq_update(scan_id)?;
            let created = commit_one_with_transfer(tx, import, prepared, matcher, None)?;
            if let Some(record) = catalog_record {
                crate::enrichment::facts::record_catalog_answer(tx, &book_id, record)?;
            }
            Ok(created)
        })
    }

    pub fn commit_transfer_import(&self, import: ImportCommit, source: BookTransferState) -> Result<bool, DatabaseError> {
        self.write(|tx| commit_one_with_transfer(tx, import, None, None, Some(source)))
    }
}

fn commit_one_with_transfer(tx: &WriteTransaction<'_>, import: ImportCommit, prepared: Option<BookAddition>, matcher: Option<ContributorNameMatcher>, transfer: Option<BookTransferState>) -> Result<bool, DatabaseError> {
    let (created, observation) = admit_import(tx, import, prepared, matcher, transfer, None)?;
    tx.project()?;
    observation.record(tx)?;
    Ok(created)
}

/// Validated folders and contributor identities shared within one scan
/// transaction. Construct after directory updates; book admission does not
/// change directory liveness.
#[derive(Default)]
pub(crate) struct ImportContext {
    directories: HashMap<DirId, bool>,
    pub(crate) contributors: ContributorResolver,
}

impl ImportContext {
    pub(crate) fn directory_is_live(&mut self, tx: &WriteTransaction<'_>, directory: &DirId) -> Result<bool, DatabaseError> {
        if let Some(live) = self.directories.get(directory) {
            return Ok(*live);
        }
        let live = directory_relative_path(tx, directory)?.is_some();
        self.directories.insert(*directory, live);
        Ok(live)
    }
}

/// Admit canonical state without rebuilding derived rows after every book.
pub(crate) fn admit_import(
    tx: &WriteTransaction<'_>, import: ImportCommit, prepared: Option<BookAddition>, matcher: Option<ContributorNameMatcher>, transfer: Option<BookTransferState>, mut context: Option<&mut ImportContext>,
) -> Result<(bool, ImportCommit), DatabaseError> {
    let ImportCommit { byte_checksum, audiobook_content_hash, parent_id, format, book_id, inspection_version, .. } = import;
    let published = &import.published;
    let hash = &book_id;
    if audiobook_content_hash.is_some() && format != BookFormat::Mp3Folder {
        return Err(DatabaseError::from("a recording fingerprint requires an MP3 audiobook"));
    }
    if byte_checksum.is_none() && audiobook_content_hash.is_none() {
        return Err(DatabaseError::from("a local book identity requires a verified content checksum"));
    }
    let live_directory = match context.as_deref_mut() {
        Some(context) => context.directory_is_live(tx, &parent_id)?,
        None => directory_relative_path(tx, &parent_id)?.is_some(),
    };
    if !live_directory {
        return Err(DatabaseError::from(format!("library folder does not exist: {parent_id}")));
    }
    if prepared.is_none() && transfer.is_none() && !tx.has_import_inspection_select(hash, format as i64, inspection_version, |row| row.get::<_, bool>(0))? {
        return Err(DatabaseError::from("book changed during import; retry the import"));
    }
    // Scans discard this result; explicit imports use it to report newly
    // created memberships, including transfers of an existing book.
    let placement_created = context.is_none()
        && tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE bd.dir_id=?1 AND b.content_hash=?2 AND bd.deleted_at IS NULL AND b.deleted_at IS NULL)",
            rusqlite::params![parent_id.to_string(), hash],
            |row| row.get::<_, bool>(0),
        )?;
    let inspected = prepared.is_some();
    let (addition, progress) = match transfer {
        Some(source) => {
            let BookTransferState { book_id: source_hash, addition, reading, chapter_read, annotations, .. } = source;
            if source_hash != book_id || addition.facts.format != format {
                return Err(DatabaseError::from("transferred book identity does not match its bytes"));
            }
            (Some(addition), Some((reading, chapter_read, annotations)))
        }
        None => (prepared, None),
    };
    if let Some(mut addition) = addition {
        // Both sources restore membership, but only the first admission writes
        // immutable facts. Transfer facts and contributor identities stay intact.
        tx.ingestion_ensure_book(hash)?;
        if inspected {
            let added_at: i64 = tx.ingestion_added_at(hash, &i64::try_from(addition.facts.added_at)?, |row| row.get(0))?;
            addition.facts.added_at = u64::try_from(added_at)?;
        }
        record_local(tx, LibraryStateEntry::BookLifecycle { book_id, value: library_replica::BookLifecycleState::Present })?;
        let has_facts: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sync_state_version WHERE state_kind='book_add' AND state_key=?1 AND state_subkey='' AND body IS NOT NULL)", [hash], |row| row.get(0))?;
        if !has_facts {
            if inspected {
                let credits = match context.as_deref_mut() {
                    Some(context) => context.contributors.resolve_credits(tx, &addition.record.contributors, matcher)?,
                    None => resolve_credits(tx, &addition.record.contributors, matcher)?,
                };
                addition.record.contributors = credits.into_iter().map(|(_, credit)| credit).collect();
            }
            record_local(tx, LibraryStateEntry::BookAdd { book_id, value: addition })?;
        }
        if inspected {
            tx.record_import_inspection(hash, format as i64, inspection_version)?;
        }
    }
    if let Some((reading, chapter_read, annotations)) = progress {
        crate::transfer::merge_transfer_progress(tx, book_id, reading, chapter_read, annotations)?;
    }
    // The published file name is authoritative: connection-free book
    // may have uniquified it while this transaction was not held. Browser
    // imports have no placement filesystem, so they skip this recheck.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let conflict: bool = tx.shared_book_name_conflict(&parent_id.to_string(), &library_model::portable_name_key(&published.name), hash, |row| row.get(0))?;
        if conflict {
            return Err(DatabaseError::from("destination filename changed during import; retry the import"));
        }
    }
    crate::projection::place_book(tx, &parent_id, hash, &published.name)?;
    Ok((placement_created, import))
}

impl ImportCommit {
    pub(crate) fn record(self, tx: &WriteTransaction<'_>) -> Result<(), DatabaseError> {
        let Self { book_id, parent_id, source_identity, byte_checksum, audiobook_content_hash, size_bytes, published, request_thumbnail, restore_paths, .. } = self;
        let hash = &book_id;
        crate::content_identity::record_origin(tx, book_id, source_identity)?;
        if let Some(checksum) = audiobook_content_hash {
            tx.execute("INSERT OR IGNORE INTO local_audiobook_content(content_hash,book_id) VALUES(?1,?2)", rusqlite::params![checksum, book_id])?;
            if byte_checksum.is_none() {
                // A folder fingerprint does not prove any particular ZIP revision.
                tx.execute("DELETE FROM local_file_content WHERE book_id=?1 AND dir_id=?2", rusqlite::params![book_id, parent_id.to_string()])?;
            }
        }
        if let Some(checksum) = byte_checksum {
            crate::content_identity::observe_content(tx, book_id, parent_id, checksum)?;
        }
        let revision = if published.published {
            crate::native::observations::Revision::Local { size: i64::try_from(size_bytes).map_err(|_| DatabaseError::from("book size exceeds SQLite range"))? }
        } else {
            crate::native::observations::Revision::Retained
        };
        crate::native::observations::record_file(tx, &parent_id.to_string(), hash, &published, revision)?;
        if request_thumbnail {
            tx.shared_request_thumbnail(hash)?;
        }
        for path in &restore_paths {
            if path.trim_start_matches('/') == published.relative_path.trim_start_matches('/') {
                continue;
            }
            if let Some((book, directory, _)) = crate::placements::book_at_path(tx, path)? {
                if book == *hash {
                    tx.execute("UPDATE book_dir SET is_downloaded=0,local_hash=NULL WHERE dir_id=?1 AND book_row_id=(SELECT row_id FROM book WHERE content_hash=?2)", (directory.to_string(), hash))?;
                }
            }
        }
        Ok(())
    }
}

include_sqlite_sql::include_sql!("src/import/sql/ingestion.sql");

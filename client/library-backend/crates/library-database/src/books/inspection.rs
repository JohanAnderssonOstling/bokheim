//! Prepare inspected book data for imports and filesystem scans.

use crate::books::audiobook::navigation_from_chapters;
use crate::sync::{normalized_description, toc_entry_count, unix_millis};
use crate::{Database, DatabaseError};
use book_inspection_contract::{CachedPdfReader, InspectedBook, PdfSourceIdentity};
use book_model::{AudiobookTrackIndex, BookFormat, BookTocDocument};
use content_address::BookId;
use include_sqlite_sql::include_sql;
use library_model::ObservedBookContent;
use library_replica::{BookAddition, BookFacts};
use rusqlite::OptionalExtension;

include_sql!("src/books/sql/inspection.sql");

/// Convert an inspection result to the common book record before the write.
pub fn prepare_book_addition(book_id: &BookId, format: BookFormat, mut inspection: InspectedBook) -> Result<BookAddition, DatabaseError> {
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
    if pdf.as_ref().is_some_and(|pdf| !pdf.valid_for(book_id)) {
        return Err(DatabaseError::from("PDF ingestion content hash or metadata is invalid"));
    }
    let recording = audiobook.map(|audio| audio.lookup);
    Ok(BookAddition { facts: BookFacts { added_at: u64::try_from(unix_millis()?)?, format }, record: metadata, navigation, recording, pdf, enrichment: None })
}

/// Verified identity inputs, before full metadata inspection.
#[derive(Clone, Copy)]
pub struct BookObservation {
    pub content: ObservedBookContent,
    pub source_identity: Option<PdfSourceIdentity>,
    pub format: BookFormat,
    pub known: Option<BookId>,
}

pub struct BookInspectionPlan {
    pub book_id: BookId,
    pub inspect: bool,
    pub cached_pdf: Option<CachedPdfReader>,
}

impl Database {
    /// Resolve a verified batch and decide which files need full inspection.
    pub fn plan_book_inspections(&self, observations: &[BookObservation]) -> Result<Vec<BookInspectionPlan>, DatabaseError> {
        self.with_read_snapshot(|| {
            observations
                .iter()
                .map(|observation| {
                    let book_id = self.resolve_observed_content(observation.content, observation.source_identity, observation.known)?;
                    let cached_pdf = if observation.format == BookFormat::Pdf { observation.content.byte_checksum().map(|checksum| self.cached_pdf_reader(checksum)).transpose()?.flatten() } else { None };
                    let saved = self.has_book_metadata(&book_id, observation.format)?;
                    let reader_ready = match observation.format {
                        BookFormat::Pdf => match observation.content.byte_checksum() {
                            Some(checksum) => self.connection.query_row(
                                "SELECT EXISTS(SELECT 1 FROM book_content WHERE book_id=?1 AND canonical_hash=?2
                         UNION ALL SELECT 1 FROM local_content_alias a WHERE a.book_id=?1 AND a.byte_hash=?2
                         AND NOT EXISTS(SELECT 1 FROM book_content WHERE book_id=?1)
                         AND NOT EXISTS(SELECT 1 FROM local_content_alias other WHERE other.book_id=?1 AND other.byte_hash!=?2))",
                                rusqlite::params![book_id, checksum],
                                |row| row.get::<_, bool>(0),
                            )?,
                            None => false,
                        },
                        BookFormat::M4b | BookFormat::Mp3Folder => self
                            .connection
                            .query_row("SELECT duration_ms,CAST(toc_json AS BLOB),CAST(tracks_json AS BLOB) FROM book WHERE content_hash=?1", [book_id], |row| {
                                Ok(crate::books::audiobook::reusable_playback_format(book_id, Some(observation.format), row.get(0)?, row.get::<_, Option<Vec<u8>>>(1)?.as_deref(), row.get::<_, Option<Vec<u8>>>(2)?.as_deref()).is_some())
                            })
                            .optional()?
                            .unwrap_or(false),
                        _ => true,
                    };
                    Ok(BookInspectionPlan { book_id, inspect: !saved || !reader_ready, cached_pdf })
                })
                .collect()
        })
    }

    /// Shared book facts can be reused even when this device did not inspect them.
    pub fn has_book_metadata(&self, hash: &BookId, format: BookFormat) -> Result<bool, DatabaseError> {
        Ok(self.connection.has_book_metadata_select(hash, format as i64, |row| row.get(0))?)
    }
}

//! Optional enrichment updates records that are already publishable.
use crate::query_methods::{blob_column, first_column, query_rows};
use crate::sync::apply::registers::record_local;
use crate::transactions::WriteTransaction;
use crate::{Database, DatabaseError};
use book_model::{BookDetails, BookFormat, BookRecord};
use content_address::BookId;
use include_sqlite_sql::include_sql;
use library_replica::storage;
use library_replica::{EnrichmentResult, LibraryStateEntry};
use metadata_contract::books::{BookEnrichment, BookEnrichmentStatus};
use rusqlite::{Connection, Error as SqlError, OptionalExtension, types::Type};

/// What the device stores about a book the metadata server hasn't answered.
#[derive(Clone, Debug)]
pub struct EnrichmentCandidate {
    pub book_id: BookId,
    pub request_key: String,
    /// Bibliographic file facts; the file's own description stays local.
    pub record: BookDetails,
    pub needs_description: bool,
    pub audiobook: bool,
    pub recording: Option<metadata_contract::audible::LookupRequest>,
    /// Local, never synchronized.
    pub filenames: Vec<String>,
}

/// The current record identifies the exact input of an optional lookup.
fn facts_input(connection: &Connection, hash: &BookId) -> Result<Option<Vec<u8>>, DatabaseError> {
    Ok(first_column(|read| connection.facts_metadata_body(hash, read))?)
}

fn request_key(body: &[u8]) -> String {
    book_model::agent_id_from_migration_seed(body).to_string()
}

impl Database {
    /// A bounded page of due lookups and its last scanned book, including corrupt inputs.
    /// Successful answers and definite misses do not expire.
    pub fn enrichment_candidates(&self, now: i64, after: Option<&BookId>, scope: Option<&[BookId]>) -> Result<(Vec<EnrichmentCandidate>, Option<BookId>), DatabaseError> {
        let mut candidates = Vec::new();
        let mut last = None;
        let scope = scope.map(serde_json::to_string).transpose()?;
        self.connection.facts_candidates(now, after, scope.as_deref(), |row| {
            let hash = row.get(0)?;
            last = Some(hash);
            let format: Option<i64> = row.get(1)?;
            let body = blob_column(row, 2)?;
            let key = request_key(body);
            let value = match storage::decode(body) {
                Ok(LibraryStateEntry::BookAdd { value, .. }) => value,
                result => {
                    log::warn!("ignoring invalid enrichment input for {hash}: {result:?}");
                    return Ok(());
                }
            };
            let recording = value.recording;
            let audiobook = matches!(format.and_then(BookFormat::from_code), Some(BookFormat::M4b | BookFormat::Mp3Folder));
            let needs_description = value.record.description.trim().is_empty();
            let record = value.record.metadata;
            candidates.push(EnrichmentCandidate { book_id: hash, request_key: key, record, needs_description, audiobook, recording, filenames: Vec::new() });
            Ok(())
        })?;
        if candidates.is_empty() {
            return Ok((candidates, last));
        }
        let hashes = candidates.iter().map(|candidate| candidate.book_id).collect::<Vec<_>>();
        let requested = serde_json::to_string(&hashes)?;
        self.connection.facts_filenames_batch(&requested, |row| {
            let index = usize::try_from(row.get::<_, i64>(0)?).map_err(|error| SqlError::FromSqlConversionFailure(0, Type::Integer, Box::new(error)))?;
            candidates[index].filenames.push(row.get(1)?);
            Ok(())
        })?;
        Ok((candidates, last))
    }

    /// Apply optional results to the current record, without holding up file
    /// publication or rolling other books back for an invalid provider result.
    /// Returns only the books whose current record changed.
    pub fn record_enrichments(&self, results: impl IntoIterator<Item = (BookId, String, BookEnrichment)>, now: i64) -> Result<Vec<BookId>, DatabaseError> {
        self.write(|tx| {
            let mut changed = Vec::new();
            for (hash, key, result) in results {
                let Some(bytes) = facts_input(tx, &hash)? else { continue };
                if key != request_key(&bytes) {
                    continue;
                }
                let LibraryStateEntry::BookAdd { value: mut addition, .. } = storage::decode(&bytes)? else { continue };
                let original = addition.clone();
                let mut retry = result.status == BookEnrichmentStatus::Failed || result.failure.is_some();
                match result.status {
                    BookEnrichmentStatus::Found => {
                        if let Some(record) = result.record {
                            addition.apply_enrichment(record, EnrichmentResult::Found { toc: result.toc, cover_id: result.cover.map(|cover| cover.id) });
                        } else {
                            retry = true;
                        }
                    }
                    BookEnrichmentStatus::NoMatch if addition.enrichment.is_none() => addition.enrichment = Some(EnrichmentResult::NoMatch),
                    BookEnrichmentStatus::NoMatch => {}
                    BookEnrichmentStatus::Failed => {}
                }
                let updated = addition != original;
                let value = LibraryStateEntry::BookAdd { book_id: hash, value: addition };
                if let Err(error) = value.validate() {
                    log::warn!("ignoring invalid enrichment for {hash}: {error}");
                    retry = true;
                } else if updated {
                    record_local(tx, value)?;
                    changed.push(hash);
                }
                tx.execute(
                    "INSERT INTO book_transfer(content_hash,enrichment_retry_at) VALUES(?1,?2)
                    ON CONFLICT(content_hash) DO UPDATE SET enrichment_retry_at=excluded.enrichment_retry_at",
                    rusqlite::params![hash, retry.then(|| now.saturating_add(60))],
                )?;
            }
            Ok(changed)
        })
    }

    /// A bounded page of books still eligible for direct cover lookup within an optional scope.
    pub fn enrichment_cover_candidates(&self, after: Option<&BookId>, scope: Option<&[BookId]>) -> Result<Vec<BookId>, DatabaseError> {
        let scope = scope.map(serde_json::to_string).transpose()?;
        Ok(query_rows(|read| self.connection.facts_cover_candidates(after, scope.as_deref(), read), |row| row.get::<_, BookId>(0))?)
    }

    pub fn enrichment_cover_input(&self, hash: &BookId) -> Result<Option<(Option<BookRecord>, Option<String>, Option<Vec<u8>>)>, DatabaseError> {
        let input: Option<(Option<Vec<u8>>, Option<String>)> = self.connection.facts_cover_input(hash, |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        let Some((body, expected)) = input else { return Ok(None) };
        let record = match body.as_deref() {
            Some(bytes) => {
                let LibraryStateEntry::BookAdd { value, .. } = storage::decode(bytes)? else {
                    return Err(DatabaseError::from("invalid stored book addition"));
                };
                let mut record = value.record;
                record.description.clear();
                Some(record)
            }
            None => None,
        };
        Ok(Some((record, expected, body)))
    }

    /// A changed record retains its own pending cover lookup.
    pub fn mark_enrichment_cover_checked_if_current(&self, hash: &BookId, body: Option<&[u8]>) -> Result<(), DatabaseError> {
        self.connection.facts_mark_cover_checked_if_current(hash, body)?;
        Ok(())
    }
}

include_sql!("src/enrichment/sql/facts.sql");

/// Completes an import's catalog answer under the caller's writer transaction.
pub(crate) fn record_catalog_answer(transaction: &WriteTransaction<'_>, hash: &BookId, record: BookRecord) -> Result<(), DatabaseError> {
    let Some(body) = facts_input(transaction, hash)? else { return Ok(()) };
    let LibraryStateEntry::BookAdd { value: mut addition, .. } = storage::decode(&body)? else {
        return Err(DatabaseError::from("invalid book record"));
    };
    if addition.enrichment.is_some() {
        return Ok(());
    }
    addition.apply_enrichment(record, EnrichmentResult::Found { toc: None, cover_id: None });
    record_local(transaction, LibraryStateEntry::BookAdd { book_id: *hash, value: addition })?;
    transaction.execute("UPDATE book_transfer SET enrichment_retry_at=NULL WHERE content_hash=?1", [hash])?;
    Ok(())
}

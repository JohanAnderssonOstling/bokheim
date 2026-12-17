//! Thumbnail jobs and the metadata server's answers.

use crate::CommittedChange;
use crate::query_methods::{first_column, query_rows};
pub(crate) use crate::shared_sql::SharedSql;
use book_model::BookFormat;
// ---- enrichment ----
// Typed thumbnail-work queue operations.

pub(crate) use crate::{Database, DatabaseError};
pub(crate) use content_address::BookId;
pub(crate) use include_sqlite_sql::include_sql;

pub mod facts;
pub use facts::EnrichmentCandidate;

impl Database {
    pub fn thumbnail_book_format(&self, hash: BookId) -> Result<Option<BookFormat>, DatabaseError> {
        let format = first_column::<Option<i64>>(|read| self.connection.thumbnail_local_format(&hash, read))?;
        format.map(|format| format.and_then(BookFormat::from_code).ok_or_else(|| DatabaseError::from("book format is missing"))).transpose()
    }

    /// Finish local generation with a cover or a pending provider lookup.
    pub fn complete_thumbnail_work(&self, hash: &BookId, has_cover: bool) -> Result<(), DatabaseError> {
        self.write(|tx| {
            tx.thumbnail_set_result(hash, if has_cover { "ready" } else { "lookup" })?;
            if has_cover {
                tx.changed(CommittedChange::Cover(*hash));
            }
            Ok(())
        })
    }

    /// Whether the server holds this book's cover.
    pub fn server_has_cover(&self, hash: &BookId) -> Result<bool, DatabaseError> {
        Ok(self.connection.thumbnail_has_remote(hash, |row| row.get(0))?)
    }

    /// Ends cover work without a cover made here.
    pub fn discard_thumbnail_work(&self, hash: &BookId) -> Result<(), DatabaseError> {
        self.connection.thumbnail_discard(hash)?;
        Ok(())
    }

    /// The next page of books with a live placement after `after`, whose
    /// cover presence on the server can be checked within an optional book scope.
    pub fn thumbnail_remote_presence_candidates(&self, after: Option<&BookId>, scope: Option<&[BookId]>) -> Result<Vec<BookId>, DatabaseError> {
        let scope = scope.map(serde_json::to_string).transpose()?;
        Ok(query_rows(|read| self.connection.thumbnail_remote_presence_candidates(after, scope.as_deref(), read), |row| row.get::<_, BookId>(0))?)
    }

    pub fn request_missing_thumbnail(&self, hash: &BookId) -> Result<(), DatabaseError> {
        self.connection.thumbnail_request_missing(hash)?;
        Ok(())
    }

    /// Queues thumbnail recovery unconditionally.
    /// Unlike [`Database::request_missing_thumbnail`], which only revives
    /// finished work, this also covers books that never had a work row.
    pub fn shared_request_thumbnail(&self, hash: &BookId) -> Result<(), DatabaseError> {
        self.connection.shared_request_thumbnail(hash)?;
        Ok(())
    }

    /// Select pending artwork without waiting for file reconciliation.
    /// A missing source leaves its job pending for a later batch.
    pub fn pending_thumbnail_preparation(&self) -> Result<Vec<BookId>, DatabaseError> {
        Ok(query_rows(|read| self.connection.pending_thumbnail_preparation(read), |row| row.get(0))?)
    }

    /// Current thumbnail work state, if any row exists.
    pub fn thumbnail_work_state(&self, hash: &BookId) -> Result<Option<String>, DatabaseError> {
        Ok(first_column(|read| self.connection.thumbnail_work_state(hash, read))?)
    }
}

include_sql!("src/enrichment/sql/enrichment.sql");

pub(crate) use super::TransfersSql;
use crate::query_methods::{query_last, query_rows};
pub(crate) use crate::*;
pub(crate) use content_address::BookId;
use library_model::{BookUploadIntent, CloudQuotaBook, RelativeBookPath};

/// Current upload intent and validated candidate paths for one book.
#[derive(Clone, Debug)]
pub struct BookUploadSnapshot {
    pub intent: Option<BookUploadIntent>,
    pub paths: Vec<RelativeBookPath>,
}

impl Database {
    /// Replace only an unchanged, never-published local upload. Canonical or
    /// recovered server revisions must never adopt arbitrary local edits.
    pub fn refresh_book_upload(&self, previous: BookUploadIntent, replacement: BookUploadIntent) -> Result<bool, DatabaseError> {
        let Some(checksum) = replacement.byte_checksum else { return Ok(false) };
        if previous.book_id != replacement.book_id || replacement.size_bytes == 0 {
            return Ok(false);
        }
        self.write(|tx| {
            let updated = tx.execute(
                "UPDATE book_transfer SET upload_id=(SELECT sequence+1 FROM upload_clock WHERE singleton=1),
                    upload_size=?3,upload_checksum=?4
                 WHERE content_hash=?1 AND upload_id=?2 AND upload_size=?5 AND upload_checksum IS ?6 AND server_has_book=0
                   AND NOT EXISTS(SELECT 1 FROM book_content WHERE book_id=?1)
                   AND NOT EXISTS(SELECT 1 FROM local_content_origin WHERE book_id=?1)
                   AND EXISTS(SELECT 1 FROM book WHERE content_hash=?1 AND deleted_at IS NULL)",
                rusqlite::params![previous.book_id, previous.id, i64::try_from(replacement.size_bytes)?, replacement.byte_checksum, i64::try_from(previous.size_bytes)?, previous.byte_checksum],
            )?;
            if updated != 0 {
                crate::content_identity::record_alias(tx, previous.book_id, checksum)?;
            }
            Ok(updated != 0)
        })
    }

    pub fn book_upload_snapshot(&self, hash: &BookId) -> Result<BookUploadSnapshot, DatabaseError> {
        let transaction = self.connection.unchecked_transaction()?;
        let intent = query_last(|read| transaction.transfer_upload_snapshot_intent(hash, read), |row| Ok(BookUploadIntent { byte_checksum: row.get(2)?, id: row.get(0)?, book_id: *hash, size_bytes: row.get::<_, i64>(1)? as u64 }))?;
        let paths = crate::placements::book_paths_in(&transaction, hash)?;
        transaction.commit()?;
        Ok(BookUploadSnapshot { intent, paths })
    }

    /// Metadata remains available for cloud books without a local file.
    pub fn book_storage_titles(&self, books: &[BookId]) -> Result<Vec<(BookId, String)>, DatabaseError> {
        let requested = serde_json::to_string(books)?;
        let mut query = self.connection.prepare_cached(
            "SELECT b.content_hash, COALESCE(NULLIF(trim(b.title),''),
                (SELECT NULLIF(bd.file_name,'') FROM book_dir bd WHERE bd.book_row_id=b.row_id ORDER BY bd.deleted_at IS NOT NULL,bd.dir_id LIMIT 1))
             FROM json_each(?1) requested JOIN book b ON b.content_hash=unhex(requested.value)",
        )?;
        Ok(query.query_map([requested], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect::<Result<_, _>>()?)
    }

    /// Distinct local books, including books awaiting file replay.
    /// Remote presence lets the account avoid charging shared books twice.
    pub fn cloud_quota_books(&self) -> Result<Vec<CloudQuotaBook>, DatabaseError> {
        let mut query = self.connection.prepare_cached(
            "SELECT b.content_hash, COALESCE(c.size_bytes,MAX(bd.size_bytes),0), COALESCE(t.server_has_book,0), COALESCE(c.canonical_hash,o.canonical_hash,t.upload_checksum,MAX(f.byte_hash),CASE WHEN length(b.content_hash)=32 THEN b.content_hash END)
             FROM book b JOIN book_dir bd ON bd.book_row_id=b.row_id
             LEFT JOIN book_transfer t ON t.content_hash=b.content_hash
             LEFT JOIN book_content c ON c.book_id=b.content_hash
             LEFT JOIN local_content_origin o ON o.book_id=b.content_hash
             LEFT JOIN local_file_content f ON f.book_id=b.content_hash AND f.dir_id=bd.dir_id AND bd.is_downloaded=1
             WHERE b.deleted_at IS NULL AND bd.deleted_at IS NULL AND (bd.is_downloaded=1 OR t.server_has_book)
             GROUP BY b.content_hash",
        )?;
        Ok(query
            .query_map([], |row| Ok(CloudQuotaBook { book_id: row.get(0)?, size_bytes: crate::sync::nonnegative_u64(row.get(1)?, 1, "book size")?, server_has_book: row.get(2)?, byte_checksum: row.get(3)? }))?
            .collect::<Result<_, _>>()?)
    }

    /// One bounded scan page and its checkpoint, including blocked intents.
    pub fn pending_book_uploads(&self, after: i64, limit: i64) -> Result<(Vec<BookUploadIntent>, Option<i64>), DatabaseError> {
        self.with_browse_snapshot(|| {
            let affected_dirs = serde_json::to_string(&crate::placements::pending_work_directories(&self.connection)?)?;
            let candidates = query_rows(
                |read| self.connection.transfer_pending_book_uploads(after, limit, &affected_dirs, read),
                |row| Ok(BookUploadIntent { byte_checksum: row.get(3)?, id: row.get(0)?, book_id: row.get::<_, BookId>(1)?, size_bytes: row.get::<_, i64>(2)? as u64 }),
            )?;
            let next = candidates.last().map(|intent| intent.id);
            let mut uploads = Vec::new();
            for intent in candidates {
                if crate::native::book_file_work(&self.connection, &intent.book_id)?.is_empty() {
                    uploads.push(intent);
                }
            }
            Ok((uploads, next))
        })
    }

    /// One page of eligible covers by content hash.
    pub fn pending_cover_uploads(&self, after: Option<&BookId>, limit: i64) -> Result<Vec<BookId>, DatabaseError> {
        Ok(query_rows(|read| self.connection.transfer_pending_cover_uploads(after, limit, read), |row| row.get(0))?)
    }
}

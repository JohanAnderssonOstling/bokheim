pub(crate) use super::TransfersSql;
use crate::content_identity::freeze_content;
pub(crate) use crate::shared_sql::SharedSql;
pub(crate) use crate::*;
pub(crate) use content_address::BookId;
use content_address::ContentHash;

impl Database {
    /// A shared book object belongs to the identity, regardless of where its
    /// live placements moved while the bytes were being downloaded.
    pub fn complete_stored_book_download(&self, hash: BookId, checksum: ContentHash, size_bytes: u64, thumbnail_set_exists: bool) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            let stored_size = i64::try_from(size_bytes)?;
            if transaction.transfer_mark_stored_book(&hash, stored_size)? == 0 {
                return Err(DatabaseError::from("book no longer has a live placement"));
            }
            freeze_content(transaction, hash, checksum, Some(size_bytes))?;
            transaction.transfer_observe_stored_book(&hash, &checksum)?;
            transaction.record_remote_asset(library_model::BlobKind::Book.storage(), &hash)?;
            if !thumbnail_set_exists {
                transaction.shared_request_thumbnail(&hash)?;
            }
            Ok(())
        })
    }

    pub fn is_book_downloaded(&self, hash: &BookId) -> Result<bool, DatabaseError> {
        Ok(self.connection.is_book_downloaded(hash, |row| row.get(0))?)
    }

    /// Checks eviction eligibility without changing local availability. Native
    /// callers must run this before removing any files, then commit eviction.
    pub fn check_local_book_eviction(&self, hash: &BookId) -> Result<bool, DatabaseError> {
        if !self.is_book_downloaded(hash)? {
            return Ok(false);
        }
        // Eviction keeps the entry but drops its bytes. Without a server copy
        // those bytes are the only copy, so refusing keeps the entry recoverable.
        if !self.remote_book_available(hash)? {
            return Err(DatabaseError::from("this book is only stored on this device; upload it before removing the download"));
        }
        Ok(true)
    }

    pub fn evict_local_book(&self, hash: &BookId) -> Result<bool, DatabaseError> {
        self.write(|transaction| {
            if !self.check_local_book_eviction(hash)? {
                return Ok(false);
            }
            transaction.asset_clear_downloaded_placements(&(&hash))?;
            transaction.asset_clear_book_paths(&(&hash))?;
            Ok(true)
        })
    }
}

//! Local file facts shared by import, scan, download, and physical reconciliation.
pub(crate) use crate::DatabaseError;
use crate::SqlParam;
pub(crate) use crate::shared_sql::SharedSql;
pub(crate) use content_address::BookId;
use content_address::ContentHash;
use library_model::PublishedStagedBook;
pub(crate) use rusqlite::Connection;
use rusqlite::OptionalExtension;

pub(crate) enum Revision {
    Local { size: i64 },
    Remote { size: i64 },
    Retained,
}

/// Record a verified local file, including an already-existing destination.
/// Membership and upload scheduling are deliberately separate operations.
pub(crate) fn record_file(connection: &Connection, directory: &str, hash: &BookId, publication: &PublishedStagedBook, revision: Revision) -> Result<(), DatabaseError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        connection.shared_scanner_publish_projection(hash, directory, &publication.relative_path, publication.physical_size_bytes.map(i64::try_from).transpose()?)?;
    }
    match revision {
        Revision::Local { size } => {
            if !connection.shared_bytes_seen(hash, |row| row.get::<_, bool>(0))? {
                let canonical_size: Option<i64> = connection.query_row("SELECT size_bytes FROM book_content WHERE book_id=?1", [hash], |row| row.get(0)).optional()?.flatten();
                connection.shared_scanner_enqueue_upload(hash, canonical_size.unwrap_or(size))?;
                let checksum = crate::content_identity::expected_hash(connection, *hash)?
                    .or(connection.query_row("SELECT byte_hash FROM local_file_content WHERE book_id=?1 AND dir_id=?2", rusqlite::params![hash, directory], |row| row.get::<_, ContentHash>(0)).optional()?);
                connection.execute("UPDATE book_transfer SET upload_checksum=?2 WHERE content_hash=?1", rusqlite::params![hash, checksum])?;
            }
            connection.shared_record_size(directory, hash, size)?;
        }
        Revision::Remote { size } => {
            connection.shared_record_size(directory, hash, size)?;
        }
        Revision::Retained => {}
    }
    connection.observations_mark_downloaded(&directory, &(&hash), &publication.fingerprint.map(u64::to_le_bytes))?;
    // Browser placements share one OPFS object; native placements are files.
    #[cfg(target_arch = "wasm32")]
    connection.shared_set_book_hash_downloaded(&hash, 1)?;
    Ok(())
}

/// Forget one observed file without changing synchronized membership.
pub(crate) fn forget_file(connection: &Connection, directory: &str, hash: &BookId) -> Result<(), DatabaseError> {
    connection.observations_mark_missing(&directory, &(&hash))?;
    connection.observations_remove_file(&directory, &(&hash))?;
    Ok(())
}

include_sqlite_sql::include_sql!("src/native/sql/observations.sql");

//! Disposable directory and book projections shared by local and remote purges.
pub(crate) use crate::DatabaseError;
use crate::SqlParam;
use crate::transactions::WriteTransaction;
use content_address::BookId;

/// Remove the disposable book row while keeping sync intent and retryable file
/// cleanup independent of its lifetime. Caller uses remote origin.
pub(crate) fn remove_book(tx: &WriteTransaction<'_>, hash: &BookId) -> Result<(), DatabaseError> {
    // Pending publications and canonical fields belong to this book too.
    // Keep only the lifecycle cell: it carries the purge to offline replicas.
    tx.purge_book_publications(&hash)?;
    tx.purge_book_registers(&hash)?;
    // All owned metadata, placements and device-local ingestion state cascade.
    tx.purge_delete_book(&hash)?;
    #[cfg(target_arch = "wasm32")]
    tx.finish_book_cleanup(*hash, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    #[test]
    fn purge_cleanup_is_scoped_and_rolls_back_if_a_later_delete_fails() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        // This fixture owns derived rows directly; do not enqueue canonical edits.

        for hash in [BookId::from_bytes([0xaa; 32]), BookId::from_bytes([0xbb; 32])] {
            db.connection.fixtures_insert_book(&hash).unwrap();
            let id = db.connection.last_insert_rowid();
            db.connection.fixtures_insert_book_language(&id).unwrap();
            db.connection.fixtures_insert_book_subject(&id).unwrap();
        }
        let first: i64 = db.connection.fixtures_read_book_row_id(&(BookId::from_bytes([0xaa; 32])), |r| r.get(0)).unwrap();
        db.connection.fixtures_create_book_subject().unwrap();
        let failed = db.write(|tx| {
            remove_book(tx, &BookId::from_bytes([0xaa; 32]))?;
            Ok(())
        });
        assert!(failed.is_err());
        assert_eq!(db.connection.fixtures_read_book_language(|r| r.get::<_, i64>(0)).unwrap(), 2);
        db.connection.fixtures_drop_TRIGGER().unwrap();
        db.write(|tx| {
            remove_book(tx, &BookId::from_bytes([0xaa; 32]))?;
            Ok(())
        })
        .unwrap();
        for table in ["book_language", "book_subject"] {
            assert_eq!(db.connection.fixtures_subject_row_count(table, Some(first), |r| r.get::<_, i64>(0)).unwrap(), 0);
            assert_eq!(db.connection.fixtures_subject_row_count(table, None, |r| r.get::<_, i64>(0)).unwrap(), 1);
        }
        assert_eq!(db.connection.fixtures_read_book(|r| r.get::<_, i64>(0)).unwrap(), 1, "only the purged row is deleted");
    }
}

include_sqlite_sql::include_sql!("src/sql/purge.sql");
#[cfg(test)]
use crate::sql_fixtures::FixturesSql;

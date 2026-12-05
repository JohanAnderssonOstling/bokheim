//! Transaction boundaries and temporary sync state, private to the database owner.
use crate::contributors::ContributorResolver;
use crate::sync::SyncApplySql;
use crate::{Database, DatabaseError};
use client_platform_runtime::profiling::ProfileSpan;
use content_address::BookId;
use rusqlite::{Connection, Transaction};
use std::{cell::RefCell, collections::BTreeMap, ops::Deref};
use sync_common::StateKey;

pub(crate) type ProjectionChanges = BTreeMap<(String, StateKey, String), Option<BookId>>;

/// Canonical edits and their disposable projections share this transaction.
/// Dropping it rolls back SQLite and discards its pending projection changes.
pub(crate) struct WriteTransaction<'a> {
    transaction: Transaction<'a>,
    changes: RefCell<ProjectionChanges>,
}

impl<'a> WriteTransaction<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Result<Self, DatabaseError> {
        let transaction = connection.unchecked_transaction()?;
        transaction.reserve_write_lock()?;
        Ok(Self { transaction, changes: RefCell::default() })
    }

    pub(crate) fn mark_projection(&self, kind: &str, key: &StateKey, subkey: &str, book: Option<BookId>) {
        self.changes.borrow_mut().insert((kind.to_owned(), key.clone(), subkey.to_owned()), book);
    }

    pub(crate) fn mark_book(&self, book: BookId) {
        self.mark_projection("book_projection", &StateKey::Book(book), "", Some(book));
    }

    pub(crate) fn project(&self) -> Result<(), DatabaseError> {
        self.project_with_contributors(&mut ContributorResolver::default())
    }

    pub(crate) fn project_with_contributors(&self, contributors: &mut ContributorResolver) -> Result<(), DatabaseError> {
        let mut changes = self.changes.borrow_mut();
        crate::projection::project(self, &changes, contributors)?;
        changes.clear();
        Ok(())
    }

    pub(crate) fn commit(self) -> Result<(), DatabaseError> {
        let projection = ProfileSpan::new("commit_projection", "transaction");
        self.project()?;
        drop(projection);
        let _commit = ProfileSpan::new("sqlite_commit", "transaction");
        self.transaction.commit()?;
        Ok(())
    }
}

impl Deref for WriteTransaction<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.transaction
    }
}
impl Database {
    /// Reserve only main: BEGIN IMMEDIATE also involves the attached read-only
    /// taxonomy. Errors and panics drop the transaction without committing.
    pub(crate) fn write<T>(&self, operation: impl FnOnce(&WriteTransaction<'_>) -> Result<T, DatabaseError>) -> Result<T, DatabaseError> {
        let tx = WriteTransaction::new(&self.connection)?;
        let value = operation(&tx)?;
        tx.commit()?;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> Database {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.connection.fixtures_create_transaction_probe().unwrap();
        db
    }

    #[test]
    fn write_boundary_commits_or_rolls_back_errors() {
        let db = database();
        db.write(|tx| {
            tx.fixtures_insert_transaction_probe()?;
            Ok(())
        })
        .unwrap();
        let failed: Result<(), _> = db.write(|tx| {
            tx.fixtures_insert_transaction_probe_3()?;
            Err(DatabaseError::from("injected error"))
        });
        assert!(failed.is_err());
        assert_eq!(db.connection.fixtures_read_transaction_probe_value(|r| r.get::<_, i64>(0)).unwrap(), 1);
        assert!(db.connection.is_autocommit());
    }

    #[test]
    fn reservation_blocks_other_main_writers_but_allows_wal_readers() {
        let path = std::env::temp_dir().join(format!("library-writer-{}.sqlite3", uuid::Uuid::new_v4()));
        let db = Database::open(&path).unwrap();
        db.initialize_library().unwrap();
        db.connection.fixtures_create_transaction_probe().unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        db.write(|_| {
            assert_eq!(other.fixtures_read_transaction_probe(|r| r.get::<_, i64>(0))?, 0);
            let error = other.fixtures_insert_transaction_probe().unwrap_err();
            assert!(matches!(error, rusqlite::Error::SqliteFailure(ref code, _) if code.code == rusqlite::ErrorCode::DatabaseBusy));
            Ok(())
        })
        .unwrap();
        other.fixtures_insert_transaction_probe_2().unwrap();
        drop(other);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
use crate::sql_fixtures::FixturesSql;

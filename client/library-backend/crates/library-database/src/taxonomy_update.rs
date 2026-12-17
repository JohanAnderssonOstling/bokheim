//! Prepare taxonomy projections outside the connection lock and skip changed books.
use crate::SqlParam;
use crate::query_methods::query_rows;
use crate::projection::write_subject_projection;
use crate::sync::apply::{SubjectProjection, project_subjects};
use crate::transactions::WriteTransaction;
use crate::{Database, DatabaseError};
use book_model::BookSubject;
use content_address::BookId;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn revision(db: &Connection) -> Result<String, DatabaseError> {
    let content: Option<String> = db.taxonomy_content_revision(|r| r.get(0)).optional()?;
    Ok(format!("{}:{}", content.as_deref().unwrap_or(subject_projection::BUNDLED_UNIFIED_TAXONOMY_REVISION_ID), subject_projection::UNIFIED_PROJECTION_VERSION))
}

type SubjectRow = (String, String, Option<String>, Option<String>);
type PreparedSubjects = (i64, BookId, Vec<SubjectRow>, SubjectProjection);

pub struct TaxonomySnapshot {
    revision: String,
    books: Vec<(i64, BookId, Vec<SubjectRow>)>,
}

fn subjects(connection: &Connection, id: i64) -> Result<Vec<SubjectRow>, DatabaseError> {
    Ok(query_rows(|callback| connection.taxonomy_book_subjects(&id, callback), |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?)
}

fn apply_book(tx: &WriteTransaction<'_>, target: &str, (id, hash, expected, projected): &PreparedSubjects) -> Result<bool, DatabaseError> {
    // Row IDs can be reused after deletion; never apply to a different book.
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM book WHERE row_id=?1 AND content_hash=?2)", (id, hash), |row| row.get::<_, bool>(0))? {
        return Ok(true);
    }
    if revision(tx)? != target || subjects(tx, *id)? != *expected {
        return Ok(false);
    }
    write_subject_projection(tx, *id, projected)?;
    Ok(true)
}

impl TaxonomySnapshot {
    pub fn read_page(&mut self, database: &Database) -> Result<bool, DatabaseError> {
        database.with_read_snapshot(|| {
            let tx = &database.connection;
            let cursor = self.books.last().map_or(0, |(id, _, _)| *id);
            let rows = query_rows(|callback| tx.taxonomy_book_page(&cursor, callback), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, BookId>(1)?)))?;
            let more = rows.len() == 128;
            for (id, hash) in rows {
                self.books.push((id, hash, subjects(tx, id)?));
            }
            Ok(more)
        })
    }

    fn prepare(self) -> Result<(String, Vec<PreparedSubjects>), DatabaseError> {
        let books = self
            .books
            .into_iter()
            .map(|(id, hash, expected)| {
                let subjects = expected.iter().cloned().map(|(name, source, authority, code)| BookSubject::new(None, name, source, authority, code).map_err(DatabaseError::from)).collect::<Result<Vec<_>, _>>()?;
                Ok((id, hash, expected, project_subjects(subjects)))
            })
            .collect::<Result<Vec<_>, DatabaseError>>()?;
        Ok((self.revision, books))
    }
}

impl Database {
    pub fn taxonomy_refresh_snapshot(&self) -> Result<Option<TaxonomySnapshot>, DatabaseError> {
        self.with_read_snapshot(|| {
            let tx = &self.connection;
            let revision = revision(tx)?;
            let old: Option<String> = tx.taxonomy_stored_revision(|r| r.get(0))?;
            if old.as_deref() == Some(revision.as_str()) {
                return Ok(None);
            }
            Ok(Some(TaxonomySnapshot { revision, books: Vec::new() }))
        })
    }

    pub fn refresh_taxonomy_assignments(&self) -> Result<(), DatabaseError> {
        let Some(mut snapshot) = self.taxonomy_refresh_snapshot()? else {
            return Ok(());
        };
        while snapshot.read_page(self)? {}
        let (target, books) = snapshot.prepare()?;
        self.write(|tx| {
            let mut complete = true;
            for book in &books {
                complete &= apply_book(tx, &target, book)?;
            }
            if complete && revision(tx)? == target {
                tx.taxonomy_set_revision(&(&target))?;
            }
            Ok(())
        })
    }
}

impl TaxonomySnapshot {
    /// Prepare bounded commands. Each command rechecks the stored source rows.
    pub fn prepare_batches(self) -> Result<impl FnMut(&Database) -> Result<bool, DatabaseError> + Send + 'static, DatabaseError> {
        let (target, books) = self.prepare()?;
        let mut books = books.into_iter();
        let mut complete = true;
        Ok(move |database: &Database| {
            let batch = books.by_ref().take(32).collect::<Vec<_>>();
            let more = books.len() > 0;
            let accepted = database.write(|tx| {
                let mut accepted = true;
                for book in &batch {
                    accepted &= apply_book(tx, &target, book)?;
                }
                if !more && complete && accepted && revision(tx)? == target {
                    tx.taxonomy_set_revision(&(&target))?;
                }
                Ok(accepted)
            })?;
            complete &= accepted;
            Ok(more)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use content_address::BookId;
    use subject_projection::{CATALOG_CONCEPT_SOURCE, UNIFIED_SYSTEM_ID};

    #[test]
    fn serving_session_defers_stale_subjects_until_maintenance() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library_deferred_taxonomy().unwrap();
        db.connection.fixtures_insert_book_3(&BookId::from_bytes([0xaa; 32])).unwrap();
        db.connection.fixtures_insert_book_unified_concept().unwrap();
        db.connection.fixtures_clear_taxonomy_revision().unwrap();
        db.initialize_library_deferred_taxonomy().unwrap();
        assert_eq!(db.connection.fixtures_read_book_unified_concept_count(|row| row.get::<_, i64>(0)).unwrap(), 1);
        db.refresh_taxonomy_assignments().unwrap();
        assert_eq!(db.connection.fixtures_read_book_unified_concept_count(|row| row.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn refresh_keeps_imported_catalog_concept_identity_without_external_codes() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.connection.fixtures_insert_book_3(&BookId::from_bytes([0xaa; 32])).unwrap();
        let subject = BookSubject::new(None, "An old display label", CATALOG_CONCEPT_SOURCE, Some(UNIFIED_SYSTEM_ID.into()), Some("concept:3915".into())).unwrap();
        let projected = project_subjects(vec![subject]);
        let book: i64 = db.connection.query_row("SELECT row_id FROM book", [], |row| row.get(0)).unwrap();
        db.write(|tx| write_subject_projection(tx, book, &projected)).unwrap();
        db.connection.fixtures_clear_taxonomy_revision().unwrap();
        db.refresh_taxonomy_assignments().unwrap();
        let concept: i64 = db.connection.query_row("SELECT concept_id FROM book_unified_concept WHERE book_row_id=?1", [book], |row| row.get(0)).unwrap();
        assert_eq!(concept, 3915);
        let source: String = db.connection.query_row("SELECT source FROM book_subject WHERE book_row_id=?1", [book], |row| row.get(0)).unwrap();
        assert_eq!(source, CATALOG_CONCEPT_SOURCE);
    }

    #[test]
    fn refresh_removes_stale_assignments_without_changing_canonical_data_and_is_idempotent() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.connection.fixtures_insert_book_3(&BookId::from_bytes([0xaa; 32])).unwrap();
        db.connection.fixtures_insert_book_subject_2().unwrap();
        db.connection.fixtures_insert_book_unified_concept().unwrap();
        db.connection.fixtures_clear_taxonomy_revision().unwrap();
        let outbox: i64 = db.connection.fixtures_read_sync_outbox_count(|r| r.get(0)).unwrap();
        db.refresh_taxonomy_assignments().unwrap();
        assert_eq!(db.connection.fixtures_read_book_unified_concept_count(|r| r.get::<_, i64>(0)).unwrap(), 0);
        let subject: (String, String, String, String) = db.connection.fixtures_read_book_subject_name_source_authority(|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
        assert_eq!(subject, ("Unmatched subject".into(), "file".into(), "unknown-authority".into(), "unknown-code".into()));
        assert_eq!(db.connection.fixtures_read_sync_outbox_count(|r| r.get::<_, i64>(0)).unwrap(), outbox);
        let changes = db.connection.total_changes();
        db.refresh_taxonomy_assignments().unwrap();
        assert_eq!(db.connection.total_changes(), changes);
    }
    #[test]
    fn failure_rolls_back_every_assignment_and_revision() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.connection.fixtures_insert_book_3(&BookId::from_bytes([0xaa; 32])).unwrap();
        db.connection.fixtures_insert_book_unified_concept().unwrap();
        db.connection.fixtures_insert_book_4(&BookId::from_bytes([0xbb; 32])).unwrap();
        db.connection.fixtures_insert_book_subject_3(&("x".repeat(4097))).unwrap();
        db.connection.fixtures_clear_taxonomy_revision().unwrap();
        assert!(db.refresh_taxonomy_assignments().is_err());
        assert_eq!(db.connection.fixtures_read_book_unified_concept_count(|r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(db.connection.fixtures_count_taxonomy_revision(|r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

include_sqlite_sql::include_sql!("src/sql/taxonomy.sql");
#[cfg(test)]
use crate::sql_fixtures::FixturesSql;

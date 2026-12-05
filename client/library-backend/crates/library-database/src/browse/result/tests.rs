use super::cache::MAX_RESULTS;
use super::*;
use crate::sql_fixtures::FixturesSql;
use book_model::{Annotation, AnnotationAnchor, AnnotationStyle};
use library_model::BrowseEntry;
use library_model::{BrowseBookSort, BrowseChipSort, HomeShelf, NotebookSort};
use rusqlite::params;
use uuid::Uuid;

fn fixture() -> Database {
    let db = Database::open(":memory:").unwrap();
    populate(&db);
    db
}

fn populate(db: &Database) {
    db.initialize_library().unwrap();
    db.connection.fixtures_detach_curated_concept_2().unwrap();
    for id in 1..=37 {
        db.connection.execute("INSERT INTO author_identity(id,stable_id,name) VALUES(?1,?2,?3)", params![id, Uuid::from_u128(id as u128).to_string(), format!("Writer {id:02}")]).unwrap();
        db.connection.fixtures_insert_book_6(&id).unwrap();
        db.connection.fixtures_insert_book_dir_2(&library_model::ROOT_DIR_ID.to_string(), &id, &format!("book{id}.epub"), &(id % 2)).unwrap();
        db.connection.fixtures_insert_book_unified_concept_2(&id, &4).unwrap();
        db.connection.execute("INSERT INTO book_contributor(book_row_id,position,author_identity_id,name,role) VALUES(?1,0,?1,?2,?3)", params![id, format!("Writer {id:02}"), b"aut".as_slice()]).unwrap();
    }
}

fn query(location: BrowseLocation) -> LibraryBrowseQuery {
    LibraryBrowseQuery { location, search: String::new(), languages: vec![], file_types: vec![], chip_sort: BrowseChipSort::Alphabetical, book_sort: BrowseBookSort::Alphabetical, hide_finished: false }
}

#[test]
fn book_metadata_changes_reject_old_pages_even_when_counts_and_headings_match() {
    let db = fixture();
    let query = query(BrowseLocation::Author(None));
    let first = db.browse(&query).unwrap();
    let revision = first.revision;
    db.connection.execute("UPDATE book SET title='Changed title' WHERE row_id=1", []).unwrap();
    assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_none());
    let fresh = db.browse(&query).unwrap();
    assert_ne!(fresh.revision, revision);
    assert_eq!(
        fresh.entries[0]
            .book()
            .or_else(|| match &fresh.entries[0] {
                BrowseEntry::Shelf(section) => section.entries[0].book(),
                _ => None,
            })
            .unwrap()
            .title,
        "Changed title"
    );
}

#[test]
fn normalized_queries_reuse_results_but_changed_filters_and_foreign_sections_do_not() {
    let db = fixture();
    let mut query = query(BrowseLocation::Books);
    query.search = "BOOK".into();
    let first = db.browse(&query).unwrap();
    let revision = first.revision;
    let prepared = db.browse_results.borrow().preparations;
    query.search = "book".into();
    assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_some());
    assert_eq!(db.browse_results.borrow().preparations, prepared);
    query.hide_finished = true;
    assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_none());
}

#[test]
fn grouping_edits_only_expire_results_that_depend_on_them() {
    let db = fixture();
    let queries = [query(BrowseLocation::Books), query(BrowseLocation::Author(None)), query(BrowseLocation::Folder(library_model::ROOT_DIR_ID))];
    let revisions = queries.each_ref().map(|query| db.browse(query).unwrap().revision);

    db.connection.execute("DELETE FROM book_unified_concept", []).unwrap();
    for (query, revision) in queries.iter().zip(&revisions) {
        assert!(db.browse(query).map(|data| (data.revision == (revision).to_string()).then_some(data)).unwrap().is_some(), "subject edits should preserve {location}", location = query.location);
    }

    db.connection.execute("UPDATE author_identity SET stable_id=?1 WHERE id=1", [Uuid::from_u128(999).to_string()]).unwrap();
    assert!(db.browse(&queries[0]).map(|data| (data.revision == (&revisions[0]).to_string()).then_some(data)).unwrap().is_some());
    assert!(db.browse(&queries[1]).map(|data| (data.revision == (&revisions[1]).to_string()).then_some(data)).unwrap().is_none());
    assert!(db.browse(&queries[2]).map(|data| (data.revision == (&revisions[2]).to_string()).then_some(data)).unwrap().is_some());

    db.connection.execute("INSERT INTO dir(id,parent_id,name) VALUES(?1,?2,'New folder')", params![Uuid::from_u128(999).to_string(), library_model::ROOT_DIR_ID.to_string()]).unwrap();
    assert!(db.browse(&queries[0]).map(|data| (data.revision == (&revisions[0]).to_string()).then_some(data)).unwrap().is_some());
    assert!(db.browse(&queries[2]).map(|data| (data.revision == (&revisions[2]).to_string()).then_some(data)).unwrap().is_none());
}

#[test]
fn eviction_rebuilds_an_unchanged_revision_and_limits_retained_results() {
    let db = fixture();
    let root = query(BrowseLocation::Books);
    let first = db.browse(&root).unwrap();
    let revision = first.revision;
    for index in 0..MAX_RESULTS + 3 {
        let mut distinct = root.clone();
        distinct.search = format!("missing {index}");
        db.browse(&distinct).unwrap();
    }
    assert!(db.browse_results.borrow().entries.len() <= MAX_RESULTS);
    let before = db.browse_results.borrow().preparations;
    let rebuilt = db.browse(&root).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().unwrap();
    assert_eq!(rebuilt.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>(), first.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>());
    assert_eq!(rebuilt.revision, revision);
    assert_eq!(db.browse_results.borrow().preparations, before + 1);
}

#[test]
fn recently_used_results_survive_capacity_eviction() {
    let db = fixture();
    let query = query(BrowseLocation::Books);
    let first = db.browse(&query).unwrap();
    let revision = first.revision;
    for index in 1..MAX_RESULTS {
        let mut distinct = query.clone();
        distinct.search = format!("missing {index}");
        db.browse(&distinct).unwrap();
    }
    // Touch the original result before exceeding capacity: the older unused
    // query should be evicted, and this result should still be reusable.
    db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().unwrap();
    let mut distinct = query.clone();
    distinct.search = "another query".into();
    db.browse(&distinct).unwrap();
    let before = db.browse_results.borrow().preparations;
    let resumed = db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().unwrap();
    assert_eq!(resumed.entries, first.entries);
    assert_eq!(resumed.revision, revision);
    assert_eq!(db.browse_results.borrow().preparations, before);
}

#[test]
fn commits_from_another_library_connection_invalidate_continuations() {
    let path = std::env::temp_dir().join(format!("browse-result-{}.db", Uuid::new_v4()));
    {
        let db = Database::open(&path).unwrap();
        populate(&db);
        let query = query(BrowseLocation::Books);
        let first = db.browse(&query).unwrap();
        let revision = first.revision;
        let changes = db.connection.total_changes();
        let writer = Database::open(&path).unwrap();
        writer.connection.execute("UPDATE book SET title='Changed by writer' WHERE row_id=1", []).unwrap();
        assert_eq!(db.connection.total_changes(), changes);
        assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_none());
        let fresh = db.browse(&query).unwrap();
        assert_ne!(fresh.revision, revision);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bookkeeping_and_no_op_writes_preserve_results() {
    let db = fixture();
    let query = query(BrowseLocation::Author(None));
    let first = db.browse(&query).unwrap();
    let revision = first.revision;
    let prepared = db.browse_results.borrow().preparations;
    db.connection.execute("UPDATE library_local_state SET scan_state='pending'", []).unwrap();
    db.connection.execute("INSERT INTO book_transfer(content_hash,cover_state) SELECT content_hash,'ready' FROM book WHERE row_id=1", []).unwrap();
    db.connection.execute("UPDATE book_transfer SET server_has_cover=1,cover_checked=1", []).unwrap();
    db.connection.execute("UPDATE book SET title=title,read_progress=read_progress", []).unwrap();
    db.connection.execute("UPDATE book_dir SET local_hash=X'0200000000000000'", []).unwrap();
    assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_some());
    assert_eq!(db.browse_results.borrow().preparations, prepared);
}

#[test]
fn rolled_back_changes_preserve_revisions_and_author_orders() {
    let db = fixture();
    let query = query(BrowseLocation::Author(None));
    let first = db.browse(&query).unwrap();
    let revision = first.revision;
    let transaction = db.connection.unchecked_transaction().unwrap();
    transaction.execute("UPDATE book SET title='Rolled back',read_progress=1", []).unwrap();
    transaction.execute("DELETE FROM book_dir WHERE book_row_id=1", []).unwrap();
    transaction.rollback().unwrap();
    let resumed = db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().unwrap();
    assert_eq!(resumed.entries, first.entries);
    assert_eq!(
        resumed
            .entries
            .iter()
            .filter_map(|entry| match entry {
                BrowseEntry::Container(section) | BrowseEntry::Shelf(section) => Some(section),
                _ => None,
            })
            .collect::<Vec<_>>(),
        first
            .entries
            .iter()
            .filter_map(|entry| match entry {
                BrowseEntry::Container(section) | BrowseEntry::Shelf(section) => Some(section),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
}

#[test]
fn external_bookkeeping_commits_preserve_result_revisions() {
    let path = std::env::temp_dir().join(format!("browse-bookkeeping-{}.db", Uuid::new_v4()));
    {
        let db = Database::open(&path).unwrap();
        populate(&db);
        let query = query(BrowseLocation::Books);
        let first = db.browse(&query).unwrap();
        let revision = first.revision;
        let writer = Database::open(&path).unwrap();
        writer.connection.execute("UPDATE library_local_state SET scan_state='pending'", []).unwrap();
        assert!(db.browse(&query).map(|data| (data.revision == (&revision).to_string()).then_some(data)).unwrap().is_some());
    }
    std::fs::remove_file(path).unwrap();
}

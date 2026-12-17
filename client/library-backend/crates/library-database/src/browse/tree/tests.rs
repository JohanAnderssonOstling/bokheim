use super::*;
use crate::sql_fixtures::FixturesSql;
use library_model::BrowseEntry;

#[test]
fn subject_cards_navigate_by_id_and_breadcrumbs_follow_taxonomy_parents() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    db.connection.fixtures_detach_curated_concept().unwrap();
    for id in 1..=6 {
        db.connection.fixtures_insert_book_6(&id).unwrap();
        db.connection.fixtures_insert_book_dir(&(library_model::ROOT_DIR_ID.to_string()), &id, &(format!("book{id}.epub"))).unwrap();
        db.connection.fixtures_insert_book_unified_concept_2(&id, &(if id <= 3 { 3 } else { 4 })).unwrap();
    }
    let mut query = library_model::LibraryBrowseQuery {
        location: BrowseLocation::Subject(library_model::ROOT_SUBJECT_ROUTE_ID),
        search: String::new(),
        file_types: vec![],
        languages: vec![],
        chip_sort: Default::default(),
        book_sort: Default::default(),
        hide_finished: false,
        downloaded_only: false,
    };
    let root = db.browse(&query).unwrap();
    assert!(root.path.is_empty());
    assert_eq!(root.entries.iter().filter_map(BrowseEntry::row).cloned().collect::<Vec<_>>()[0].id, BrowseLocation::Subject(1));
    let science = &root
        .entries
        .iter()
        .filter_map(|entry| match entry {
            BrowseEntry::Container(section) | BrowseEntry::Shelf(section) => Some(section),
            _ => None,
        })
        .collect::<Vec<_>>()[0];
    assert_eq!(science.parent.id, BrowseLocation::Subject(1));
    assert_eq!(science.entries.iter().filter_map(BrowseEntry::row).collect::<Vec<_>>().iter().map(|child| (child.id, child.name.as_str())).collect::<Vec<_>>(), [(BrowseLocation::Subject(2), "Physics")]);
    query.location = BrowseLocation::Subject(3);
    let quantum = db.browse(&query).unwrap();
    assert_eq!(quantum.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>().len(), 3);
    assert_eq!(quantum.path.iter().map(|segment| (segment.id, segment.name.as_str())).collect::<Vec<_>>(), [(BrowseLocation::Subject(1), "Science"), (BrowseLocation::Subject(2), "Physics"), (BrowseLocation::Subject(3), "Quantum")]);
    db.connection.fixtures_update_curated_concept_preferred_label_fields().unwrap();
    let renamed = db.browse(&query).unwrap();
    assert_eq!(renamed.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>().len(), 3);
    assert_eq!(
        renamed.path.iter().map(|segment| (segment.id, segment.name.as_str())).collect::<Vec<_>>(),
        [(BrowseLocation::Subject(1), "1 / science"), (BrowseLocation::Subject(2), "Physics"), (BrowseLocation::Subject(3), "Quantum / fields")]
    );
    query.location = BrowseLocation::Subject(library_model::ROOT_SUBJECT_ROUTE_ID);
    query.search = "fields".into();
    assert_eq!(db.browse(&query).unwrap().entries.iter().filter_map(BrowseEntry::row).cloned().collect::<Vec<_>>()[0].id, BrowseLocation::Subject(3));
    assert!(db.connection.is_autocommit());
}
#[test]
fn multiple_routes_filters_search_scope_and_taxonomy_edits_are_read_live() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    db.connection.fixtures_detach_curated_concept_2().unwrap();
    for id in 1..=3 {
        db.connection.fixtures_insert_book_6(&id).unwrap();
        db.connection.fixtures_insert_book_dir_2(&(library_model::ROOT_DIR_ID.to_string()), &id, &(format!("book{id}.epub")), &(i64::from(id == 1))).unwrap();
        db.connection.fixtures_insert_book_unified_concept_4(&id).unwrap();
        db.connection.fixtures_insert_book_language_2(&id, &(if id == 1 { "en" } else { "sv" })).unwrap();
    }
    db.connection.fixtures_insert_book_unified_concept_5().unwrap();
    let mut query = library_model::LibraryBrowseQuery {
        location: library_model::BrowseLocation::Subject(0),
        search: String::new(),
        file_types: vec![],
        languages: vec![],
        chip_sort: Default::default(),
        book_sort: Default::default(),
        hide_finished: false,
        downloaded_only: false,
    };
    db.connection.pragma_update(None, "query_only", true).unwrap();
    let root = db.browse(&query).unwrap();
    assert_eq!(root.entries.iter().filter_map(BrowseEntry::row).cloned().collect::<Vec<_>>().iter().map(|row| (row.name.as_str(), row.book_count)).collect::<Vec<_>>(), [("Other", 3), ("Science", 3)]);
    assert_eq!(
        root.entries
            .iter()
            .filter_map(|entry| match entry {
                BrowseEntry::Container(section) | BrowseEntry::Shelf(section) => Some(section),
                _ => None,
            })
            .collect::<Vec<_>>()
            .len(),
        2
    );
    query.search = "book".into();
    assert_eq!(db.browse(&query).unwrap().entries.iter().filter_map(BrowseEntry::book).collect::<Vec<_>>().len(), 3, "multiple routes must not duplicate cards");
    query.location = library_model::BrowseLocation::Subject(1);
    query.search = "Other".into();
    let searched = db.browse(&query).unwrap();
    assert!(searched.entries.iter().filter_map(BrowseEntry::book).collect::<Vec<_>>().is_empty() && searched.entries.iter().filter_map(BrowseEntry::row).collect::<Vec<_>>().is_empty(), "search stays inside the selected subject");
    query.location = library_model::BrowseLocation::Subject(0);
    query.search.clear();
    query.languages = vec!["en".into()];
    let filtered = db.browse(&query).unwrap();
    assert_eq!(filtered.entries.iter().filter_map(BrowseEntry::row).collect::<Vec<_>>().iter().map(|row| (row.name.as_str(), row.book_count)).collect::<Vec<_>>(), [("Other", 1), ("Science", 1)], "filters keep the stored taxonomy parents");
    query.languages.clear();
}

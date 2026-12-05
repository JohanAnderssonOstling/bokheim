use super::*;
use book_model::{AnnotationAnchor, AnnotationStyle, BookFormat};
use library_model::{BrowseEntry, LibraryFileTypeFilter, NotebookContents, NotebookQuery, NotebookSort, ROOT_DIR_ID};

fn book(db: &Database, byte: u8, title: &str, format: BookFormat, downloaded: bool) -> BookId {
    let id = BookId::from_bytes([byte; 32]);
    db.connection.execute("INSERT INTO book(content_hash,title,format) VALUES(?1,?2,?3)", params![id, title, format as i64]).unwrap();
    db.connection
        .execute(
            "INSERT INTO book_dir(dir_id,book_row_id,file_name,local_hash,is_downloaded) SELECT ?1,row_id,?2,X'0100000000000000',?3 FROM book WHERE content_hash=?4",
            params![ROOT_DIR_ID.to_string(), format!("{byte}.epub"), downloaded, id],
        )
        .unwrap();
    id
}

fn annotation(db: &Database, book: BookId, id: &str, created: u64, text: &str, note: &str) -> Annotation {
    let annotation = Annotation {
        kind: book_model::AnnotationKind::Passage,
        source: book_model::AnnotationSource::User,
        recurrence: None,
        id: id.into(),
        book_id: book,
        anchor: AnnotationAnchor::epub_publication_cfi("epubcfi(/6/2!/4/2/1:0)"),
        exact_text: text.into(),
        style: AnnotationStyle::Highlight,
        color: 0xe0bb4b,
        note: note.into(),
        created_at: created,
        modified_at: created,
        toc_ordinal: None,
        progress: Some(book_model::ReadProgress::new(10.0).unwrap()),
        deleted: false,
    };
    db.upsert_annotation(&annotation).unwrap();
    annotation
}

fn read_notebook(db: &Database, query: &NotebookQuery) -> crate::LibraryBrowseData {
    db.browse(&query.browse_query()).unwrap()
}

#[test]
fn notebook_search_filters_ordering_and_deletions_share_live_membership() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    let zed = book(&db, 11, "Zed", BookFormat::Epub, true);
    let alpha = book(&db, 12, "Alpha", BookFormat::Pdf, false);
    annotation(&db, zed, "one", 30, "A passage", "Ångström and 100% literal");
    let mut newer = annotation(&db, zed, "two", 40, "Second passage", "");
    annotation(&db, alpha, "three", 10, "A different book", "");
    let query = NotebookQuery::default();
    let first = read_notebook(&db, &query);
    assert_eq!(first.entries.len(), 2);
    assert_eq!(first.entries[0].book().unwrap().library_file(), Some(zed));
    let NotebookContents::Annotations(initial) = &first.notebook[&zed] else { panic!("annotations") };
    assert_eq!(initial.annotations.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["two", "one"]);
    assert_eq!(first.entries[1].book().unwrap().library_file(), Some(alpha));
    let revision = first.revision.as_str();
    // Inserting a newer annotation changes the order without changing totals.
    let newest = annotation(&db, alpha, "newest", 100, "New passage", "");
    assert_ne!(read_notebook(&db, &query).revision, revision);
    let changed = read_notebook(&db, &query);
    assert_eq!(changed.entries[0].book().unwrap().library_file(), Some(alpha));
    let revision = changed.revision.as_str();
    db.delete_annotation(&newest.id, 101).unwrap();
    assert_ne!(read_notebook(&db, &query).revision, revision);
    let named = read_notebook(&db, &NotebookQuery { sort: NotebookSort::BookName, ..query.clone() });
    assert_eq!(named.entries[0].book().unwrap().library_file(), Some(alpha));
    let found = read_notebook(&db, &NotebookQuery { search: "angstrom".into(), ..query.clone() });
    assert_eq!(found.entries.len(), 1);
    assert_eq!(
        match &found.notebook[&zed] {
            NotebookContents::Annotations(page) => &page.annotations[0].id,
            _ => panic!("annotations"),
        },
        "one"
    );
    assert_eq!(read_notebook(&db, &NotebookQuery { search: "%".into(), ..query.clone() }).entries.len(), 1);
    assert_eq!(read_notebook(&db, &NotebookQuery { search: "_".into(), ..query.clone() }).entries.len(), 0);
    let pdf = read_notebook(&db, &NotebookQuery { formats: vec![LibraryFileTypeFilter::Pdf], ..query.clone() });
    assert_eq!(pdf.entries.len(), 1);
    assert_eq!(pdf.entries[0].book().unwrap().library_file(), Some(alpha));
    newer.note = "Changed while notebook was open".into();
    newer.modified_at = 50;
    db.upsert_annotation(&newer).unwrap();
    let changed = read_notebook(&db, &NotebookQuery { search: "Changed".into(), ..query.clone() });
    assert!(matches!(&changed.notebook[&zed], NotebookContents::Annotations(page) if page.annotations[0].id == "two"));
    db.delete_annotation("two", 60).unwrap();
    assert!(read_notebook(&db, &NotebookQuery { search: "Changed".into(), ..query.clone() }).entries.is_empty());
    db.connection.execute("UPDATE book SET deleted_at=70 WHERE content_hash=?1", [zed]).unwrap();
    assert_eq!(read_notebook(&db, &query).entries.len(), 1);
    db.connection.execute("UPDATE book_dir SET deleted_at=80 WHERE book_row_id=(SELECT row_id FROM book WHERE content_hash=?1)", [alpha]).unwrap();
    assert!(read_notebook(&db, &query).entries.is_empty());
    for index in 0..40 {
        let id = book(&db, 100 + index, &format!("Refresh book {index}"), BookFormat::Epub, true);
        annotation(&db, id, &format!("refresh-{index}"), index as u64, "A passage", "");
    }
    let refreshed = read_notebook(&db, &query);
    assert_eq!(refreshed.entries.len(), 40, "refreshing an existing flow must not require repeated searches in 32-book chunks");
    assert_eq!(refreshed.entries.len(), refreshed.entries.len());
}

#[test]
fn annotation_windows_are_bounded_ordered_and_filtered() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    let id = book(&db, 25, "Paged book", BookFormat::Epub, true);
    for index in 0..70 {
        let mut value = annotation(&db, id, &format!("paged-{index:03}"), index + 1, "Find this passage", "");
        value.toc_ordinal = Some((69 - index) as i64);
        db.upsert_annotation(&value).unwrap();
    }
    let query = NotebookQuery::default();
    let NotebookContents::Annotations(first) = read_notebook(&db, &query).notebook.remove(&id).unwrap() else { panic!("annotations") };
    assert_eq!(first.annotations.len(), NOTEBOOK_ANNOTATION_PAGE_SIZE);
    assert!(first.has_more);
    assert_eq!(first.annotations[0].id, "paged-069");
    let next = db.notebook_annotations(&query, &first.revision, id, 32).unwrap().unwrap();
    assert_eq!(next.annotations.len(), 32);
    assert!(next.has_more);
    assert_eq!(next.annotations[0].id, "paged-037");
    let last = db.notebook_annotations(&query, &first.revision, id, 64).unwrap().unwrap();
    assert_eq!(last.annotations.len(), 6);
    assert!(!last.has_more);
    let located = NotebookQuery { sort: NotebookSort::BookName, ..query.clone() };
    let located_revision = read_notebook(&db, &located).revision;
    assert_eq!(db.notebook_annotations(&located, &located_revision, id, 32).unwrap().unwrap().annotations[0].toc_ordinal, Some(32));
    let missing = NotebookQuery { search: "missing phrase".into(), ..query.clone() };
    let missing_revision = read_notebook(&db, &missing).revision;
    assert!(db.notebook_annotations(&missing, &missing_revision, id, 0).unwrap().unwrap().annotations.is_empty());
    annotation(&db, id, "paged-new", 100, "Find this passage", "");
    assert!(db.notebook_annotations(&query, &first.revision, id, 32).unwrap().is_none(), "annotation paging must reject a changed order");
    let revision = read_notebook(&db, &query).revision;
    let refreshed = db.notebook_annotations(&query, &revision, id, 32).unwrap().unwrap();
    assert_eq!(refreshed.offset, 32);
    assert_eq!(refreshed.annotations[0].id, "paged-038");
    for index in 0..65 {
        db.delete_annotation(&format!("paged-{index:03}"), 200).unwrap();
    }
    let revision = read_notebook(&db, &query).revision;
    let shortened = db.notebook_annotations(&query, &revision, id, 64).unwrap().unwrap();
    assert_eq!(shortened.offset, 0, "a deleted window clamps to the last surviving one in the same request");
    assert_eq!(shortened.annotations.len(), 6);
    assert_eq!(db.connection.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), crate::LIBRARY_SCHEMA_VERSION);
}

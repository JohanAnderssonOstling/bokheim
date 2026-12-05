use content_address::BookId;
use library_database::{Database, NativeBookSnapshot};
use library_model::ROOT_DIR_ID;

#[test]
fn late_download_requeues_removal_after_purge_work_has_finished() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    let hash = BookId::from_bytes([0xaa; 32]);
    // The book and its original purge jobs are already gone when the download finishes.
    let snapshot =
        NativeBookSnapshot { book_id: hash, directory: ROOT_DIR_ID, name: "book.epub".into(), relative_path: "/book.epub".into(), occupied_names: Vec::new(), format: book_model::BookFormat::Epub, audiobook_track_titles: Vec::new() };
    let mut publication = library_model::PublishedStagedBook { physical_size_bytes: None, name: "book (1).epub".into(), relative_path: "/book (1).epub".into(), published: false, fingerprint: Some(1) };
    db.complete_downloaded_book_with_content(snapshot.clone(), publication.clone(), 123, content_address::ContentHash::new(&"a".repeat(64)), true).unwrap();
    assert!(db.native_file_work(None).unwrap().is_empty());

    publication.published = true;
    db.complete_downloaded_book_with_content(snapshot.clone(), publication.clone(), 123, content_address::ContentHash::new(&"a".repeat(64)), true).unwrap();
    let jobs = db.native_file_work(None).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].operation, "remove");
    assert_eq!(jobs[0].book_id, hash);
    assert_eq!(jobs[0].cleanup_path.as_ref().unwrap(), &publication.relative_path);

    db.complete_downloaded_book_with_content(snapshot, publication, 123, content_address::ContentHash::new(&"a".repeat(64)), true).unwrap();
    assert_eq!(db.native_file_work(None).unwrap().len(), 1, "retrying completion must not duplicate deletion work");
}

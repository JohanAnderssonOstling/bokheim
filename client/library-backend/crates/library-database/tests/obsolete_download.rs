use content_address::{BookId, ContentHash};
use library_database::{Database, NativeBookSnapshot};
use library_model::ROOT_DIR_ID;

#[test]
fn late_download_does_not_publish_after_purge_work_has_finished() {
    let db = Database::open(":memory:").unwrap();
    db.initialize_library().unwrap();
    let hash = BookId::from_bytes([0xaa; 32]);
    // The book and its original purge jobs are already gone when the download finishes.
    let snapshot = NativeBookSnapshot { book_id: hash, directory: ROOT_DIR_ID, relative_path: "/book.epub".into(), occupied_names: Vec::new(), format: book_model::BookFormat::Epub, audiobook_track_titles: Vec::new() };
    let completed = db.complete_downloaded_book_with_content(snapshot, 123, ContentHash::new(&"a".repeat(64)), |_| panic!("retired download must not publish")).unwrap();
    assert!(!completed);
    assert!(db.native_file_work(None).unwrap().is_empty());
}

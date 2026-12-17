#![cfg(not(target_arch = "wasm32"))]
use crate::placement::FileScope;
use crate::ingestion::reader_import::test_importer;
use crate::placement as asset_workflow;
#[tokio::test]
async fn import_workflow_preserves_foreign_files() {
    let root = tempfile::tempdir().unwrap();
    let importer = test_importer(root.path()).await;
    let db = &importer.database;
    let store = &importer.storage;
    let owned_parent_id = *(&library_model::ROOT_DIR_ID);
    let owned_name = "Shelf".to_owned();
    let dir = db.run(move |database| database.create_directory(&owned_parent_id, &owned_name)).await.unwrap().id;
    asset_workflow::finish_file_changes(&store, &db, FileScope::Directories(vec![dir])).await.1.unwrap();
    std::fs::write(root.path().join("Shelf/book.epub"), b"foreign book").unwrap();
    let source = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("crates/book-inspection/tests/fixtures/back-matter-evidence.epub");
    let bytes = std::fs::read(&source).unwrap();
    let imported = importer.import_stored_book(dir, "book.epub".into(), source).await.unwrap();
    let hash = imported.book_id;
    let paths = db.query(move |database| database.book_paths(&hash)).await.unwrap();
    assert_eq!(paths[0].file_name(), "book 2.epub");
    assert_eq!(std::fs::read(root.path().join("Shelf/book.epub")).unwrap(), b"foreign book");
    assert_eq!(std::fs::read(root.path().join("Shelf/book 2.epub")).unwrap(), bytes);
}

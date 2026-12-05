#![cfg(not(target_arch = "wasm32"))]
use crate::placement as asset_workflow;
use library_database::DatabaseClient;
use library_files::AssetStore;
#[tokio::test]
async fn import_workflow_preserves_foreign_files() {
    let root = tempfile::tempdir().unwrap();
    let db = DatabaseClient::open(root.path().join("library.db")).await.unwrap();
    db.run(move |database| database.initialize_library()).await.unwrap();
    let store = AssetStore::open(root.path().to_str().unwrap(), &root.path().join(".bokheim/private-assets")).unwrap();
    let owned_parent_id = *(&library_model::ROOT_DIR_ID);
    let owned_name = (*(&"Shelf".into())).clone();
    let dir = db.run(move |database| database.create_directory(&owned_parent_id, &owned_name)).await.unwrap().id;
    asset_workflow::prepare_directories(&store, &db, &[dir]).await.unwrap();
    std::fs::write(root.path().join("Shelf/book.epub"), b"foreign book").unwrap();
    let bytes = vec![7u8; 150_000];
    let staged = asset_workflow::stage_import(&store, &db, dir, "book.epub", Box::new(std::io::Cursor::new(bytes.clone()))).await.unwrap();
    let hash = content_address::BookId::from_initial_content((blake3::hash(&bytes)).into());
    let _lease = store.lease_book(&hash).await.unwrap();
    let published = asset_workflow::publish_import(&store, &db, dir, "book.epub", staged, false).await.unwrap();
    assert_eq!(published.name, "book 2.epub");
    assert_eq!(std::fs::read(root.path().join("Shelf/book.epub")).unwrap(), b"foreign book");
    assert_eq!(std::fs::read(root.path().join("Shelf/book 2.epub")).unwrap(), bytes);
}

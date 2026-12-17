use book_model::EpubCfi;
use book_model::BookLocation;
use super::*;
use crate::app::AppDataLocation;
use crate::executor;
use crate::host::BackendLaunch;
use library_backend::LibraryClient;
use library_model::BrowseEntry;
use library_model::{BrowseLocation, DownloadState, LibraryBrowseQuery, ROOT_DIR_ID};
use std::sync::Arc;
use std::time::Duration;
use std::{fs, path::Path};

fn query() -> LibraryBrowseQuery {
    LibraryBrowseQuery { location: BrowseLocation::Books, search: String::new(), file_types: vec![], languages: vec![], chip_sort: Default::default(), book_sort: Default::default(), hide_finished: false, downloaded_only: false }
}

#[tokio::test]
async fn a_failed_file_lookup_triggers_recovery_without_a_polling_tick() {
    let directory = tempfile::tempdir().unwrap();
    let context = BackendLaunch::initialize(AppDataLocation::native_path(directory.path().join("app"))).unwrap().into_context().unwrap();
    let backend = AppBackend::new(context).await.unwrap();
    backend.open_startup_libraries().await.unwrap();
    backend.start_background();
    let entry = backend.library_service.create_with_asset_storage("Books".into(), false).await.unwrap();
    let id = *entry.library_id();
    let mut client = LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(()));
    let import_source = tempfile::NamedTempFile::new().unwrap();
    fs::write(import_source.path(), include_bytes!("../../../../library-backend/tests/fixtures/cloud-cover.epub")).unwrap();
    let hash = client.import_stored_book(ROOT_DIR_ID, "Book.epub".into(), import_source.path().to_owned()).await.unwrap();
    let root = Path::new(entry.storage_locator());
    // Library metadata changes are deliberately ignored by the file watcher.
    fs::remove_file(root.join(".bokheim-library.json")).unwrap();
    fs::remove_file(root.join("Book.epub")).unwrap();
    assert_eq!(client.download_state(hash).await.unwrap(), DownloadState::NotDownloaded);
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            // Recovery reopens the library, so reconnect like the UI does.
            match client.browse(query()).await {
                Ok(page) if root.join(".bokheim-library.json").exists() && page.entries.iter().filter_map(BrowseEntry::book).next().is_none() => break,
                Ok(_) => {}
                Err(_) => {
                    if let Ok(handle) = backend.library_service.handle(&id) {
                        client = LibraryClient::new(handle, Arc::new(()));
                    }
                }
            }
            executor::sleep(Duration::from_millis(20)).await.unwrap();
        }
    })
    .await
    .expect("file lookup failure must wake recovery immediately");
    assert_eq!(library_registry::read_library_manifest(root).unwrap().unwrap().0, id);
    assert_eq!(client.book_count().await.unwrap(), 1);
}

#[tokio::test]
async fn dismount_and_remount_preserve_reading_state_for_reconnected_clients() {
    let directory = tempfile::tempdir().unwrap();
    let context = BackendLaunch::initialize(AppDataLocation::native_path(directory.path().join("app"))).unwrap().into_context().unwrap();
    let backend = AppBackend::new(context).await.unwrap();
    backend.open_startup_libraries().await.unwrap();
    backend.start_background();
    let entry = backend.library_service.create_with_asset_storage("Books".into(), false).await.unwrap();
    let id = *entry.library_id();
    let handle = backend.library_service.handle(&id).unwrap();
    let client = LibraryClient::new(handle, Arc::new(()));
    let import_source = tempfile::NamedTempFile::new().unwrap();
    fs::write(import_source.path(), include_bytes!("../../../../library-backend/tests/fixtures/cloud-cover.epub")).unwrap();
    let hash = client.import_stored_book(ROOT_DIR_ID, "Book.epub".into(), import_source.path().to_owned()).await.unwrap();
    client.update_reading_position(hash, library_backend::client::persistence::ReadingPositionUpdate { position: BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap()), percent: 0.5, entry: None }).await.unwrap();
    let updates = client.updates().unwrap();
    assert_eq!(client.browse(query()).await.unwrap().entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>().len(), 1);

    let root = Path::new(entry.storage_locator());
    let parked = directory.path().join("disconnected");
    fs::rename(root, &parked).unwrap();
    fs::create_dir(root).unwrap(); // The empty directory underneath a mount.
    backend.library_service.recover_library_root(id).await.unwrap();

    // Recovery reopens the library. Old clients are closed; the UI reconnects.
    while updates.recv().await.is_ok() {}
    assert!(client.book_count().await.is_err());
    let mut client = LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(()));
    assert_eq!(library_registry::read_library_manifest(root).unwrap().unwrap().0, id);
    assert!(!root.join("Book.epub").exists());
    assert_eq!(client.book_count().await.unwrap(), 1, "canonical membership survives");
    assert!(client.browse(query()).await.unwrap().entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>().is_empty());
    assert_eq!(client.download_state(hash).await.unwrap(), DownloadState::NotDownloaded);
    assert_eq!(client.reading_position(hash).await.unwrap(), Some(BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap())));

    fs::remove_dir_all(root).unwrap();
    fs::rename(&parked, root).unwrap();
    // Reading availability detects the returning storage identity and
    // wakes recovery even when the old filesystem watcher misses remount.
    assert_eq!(client.download_state(hash).await.unwrap(), DownloadState::NotDownloaded);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match client.download_state(hash).await {
                Ok(DownloadState::Downloaded) => break,
                Ok(_) => {}
                // Recovery of the returning mount reopens the library again.
                Err(_) => {
                    if let Ok(handle) = backend.library_service.handle(&id) {
                        client = LibraryClient::new(handle, Arc::new(()));
                    }
                }
            }
            executor::sleep(Duration::from_millis(20)).await.unwrap();
        }
    })
    .await
    .expect("a returning mount must be rescanned");
    assert_eq!(client.browse(query()).await.unwrap().entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>().len(), 1);
    assert_eq!(client.reading_position(hash).await.unwrap(), Some(BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap())));
}

#[tokio::test]
async fn a_relocated_root_reopens_for_a_new_client() {
    let directory = tempfile::tempdir().unwrap();
    let context = BackendLaunch::initialize(AppDataLocation::native_path(directory.path())).unwrap().into_context().unwrap();
    let backend = AppBackend::new(context).await.unwrap();
    backend.open_startup_libraries().await.unwrap();
    backend.start_background();
    let entry = backend.library_service.create_with_asset_storage("Books".into(), false).await.unwrap();
    let id = *entry.library_id();
    let client = LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(()));
    let updates = client.updates().unwrap();
    let root = Path::new(entry.storage_locator());
    let moved = root.with_file_name("Moved");
    fs::rename(root, &moved).unwrap();
    backend.library_service.recover_library_root(id).await.unwrap();
    assert_eq!(Path::new(backend.library_service.entry(&id).await.unwrap().storage_locator()), moved);
    assert!(!root.exists());
    while updates.recv().await.is_ok() {}
    assert!(client.book_count().await.is_err(), "the old client is retired");
    let client = LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(()));
    assert_eq!(client.book_count().await.unwrap(), 0);
}

use super::*;
use crate::app::data::AppDataLocation;
use crate::host::BackendLaunch;
use library_backend::LibrarySyncState;

#[tokio::test]
async fn unavailable_library_does_not_block_account_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let backend = AppBackend::new(BackendLaunch::initialize(AppDataLocation::native_path(root.path())).unwrap().into_context().unwrap()).await.unwrap();
    backend.open_startup_libraries().await.unwrap();
    backend.start_background();
    let library = backend.library_service.create_with_asset_storage("Unavailable".to_owned(), false).await.unwrap();
    let id = *library.library_id();
    backend.library_service.retire(&id);

    let snapshot = backend.account_service.account_details().await.unwrap();
    let (usage, _) = backend.library_service.storage_usage().await.unwrap();
    let status = snapshot.sync_statuses.iter().find(|status| status.library_id == id).unwrap();
    assert_eq!(status.state, LibrarySyncState::Unavailable);
    assert!(!status.asset_storage_enabled);
    let usage = usage.iter().find(|usage| usage.library_id == id).unwrap();
    assert_eq!(usage.used_bytes, Some(0));
}

#[tokio::test]
async fn discovery_reopens_an_existing_registered_library() {
    let root = tempfile::tempdir().unwrap();
    let backend = AppBackend::new(BackendLaunch::initialize(AppDataLocation::native_path(root.path())).unwrap().into_context().unwrap()).await.unwrap();
    backend.open_startup_libraries().await.unwrap();
    backend.start_background();
    let library = backend.library_service.create_with_asset_storage("Existing".to_owned(), true).await.unwrap();
    let id = *library.library_id();
    backend.library_service.retire(&id);

    let remote = [account_contract::LibraryDefinition { library_id: id, library_name: "Existing".to_owned() }];
    backend.library_service.attach_remote_libraries(&remote, &backend.library_service.account_identity().await.unwrap()).await.unwrap();
    assert!(backend.library_service.handle(&id).is_ok());
}

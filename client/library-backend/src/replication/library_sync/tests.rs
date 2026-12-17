use crate::placement::FileScope;
use super::*;
use crate::database::LibraryDatabase;
use account_client::Url;
use account_client::{AccountSession, Session};
use library_model::{BookFileActivity, DirId, LibraryUpdate, ROOT_DIR_ID};
use library_registry::LibraryRegistry;
use library_services::account::LibraryAccount;
use sync_common::SyncCursor;

async fn fixture(server_url: Url, account: LibraryAccount) -> (tempfile::TempDir, LibraryResources) {
    let root = tempfile::tempdir().unwrap();
    let database = LibraryDatabase::open(root.path().join("library.sqlite3")).await.unwrap();
    database.run(move |database| database.initialize_library()).await.unwrap();
    let owned_dir_id = *(&DirId::from_u128(1));
    let owned_name = "Offline shelf".to_owned();
    database.run(move |database| database.create_directory_with_id(&owned_dir_id, &ROOT_DIR_ID, &owned_name)).await.unwrap();
    database.run(move |database| database.set_last_successful_sync_at(123)).await.unwrap();
    let mut sync = {
        let task_root = root.path();
        let registry = library_registry::LibraryRegistry::open(task_root.join(".bokheim/account").to_string_lossy()).unwrap();
        let account = account_client::AccountSession::load(registry, "https://example.com".parse().unwrap()).unwrap();
        let id = library_model::LibraryId::new_v4();
        LibraryResources::open(crate::library::LibraryOpenOptions {
            id,
            remote_id: id,
            root: task_root.to_string_lossy().into_owned(),
            database_locator: task_root.join("library.sqlite3").to_string_lossy().into_owned(),
            assets_locator: task_root.join(".bokheim/private-assets").to_string_lossy().into_owned(),
            storage_identity: None,
            default_sync_server_url: "https://example.com".parse().unwrap(),
            metadata_server_url: "http://127.0.0.1:1".into(),
            asset_storage_enabled: false,
            reset_remote: false,
            reset_local_presence: false,
            account: library_services::account::LibraryAccount::new(&account),
            cpu: std::sync::Arc::new(cpu_host::NativeHost),
            root_failures: None,
        })
        .await
        .unwrap()
    };
    sync.server_url = server_url;
    sync.account = account;
    crate::placement::finish_file_changes(&sync.storage, &sync.database, FileScope::All).await.1.unwrap();
    (root, sync)
}

#[tokio::test]
async fn signed_out_passes_leave_queued_changes_and_sync_status_untouched() {
    let account_root = tempfile::tempdir().unwrap();
    let registry = LibraryRegistry::open(account_root.path().to_string_lossy()).unwrap();
    let server: Url = "https://example.com".parse().unwrap();
    let session = AccountSession::load(registry, server.clone()).unwrap();
    let (root, sync) = fixture(server, LibraryAccount::new(&session)).await;
    let updates = sync.events.subscribe();
    assert_eq!(updates.try_recv().unwrap(), LibraryUpdate::BookFileActivity(BookFileActivity::Idle));
    let watermark = sync.database.run(move |database| database.sync_outbox_watermark()).await.unwrap();
    assert!(watermark > 0);
    let probe = rusqlite::Connection::open(root.path().join("library.sqlite3")).unwrap();
    probe.execute_batch("CREATE TRIGGER reject_signed_out_preparation BEFORE UPDATE ON sync_outbox BEGIN SELECT RAISE(ABORT, 'signed-out sync must not prepare the outbox'); END;").unwrap();
    for outbox_only in [false, true] {
        let result = if outbox_only { sync.drain_outbox().await } else { sync.synchronize().await };
        result.unwrap();
        assert!(updates.try_recv().is_err());
        assert_eq!(sync.database.run(move |database| database.sync_outbox_watermark()).await.unwrap(), watermark);
        assert_eq!(sync.database.run(move |database| database.sync_pull_cursor()).await.unwrap(), SyncCursor::default());
        assert_eq!(sync.database.run(move |database| database.stored_sync_status()).await.unwrap().last_synced_at, Some(123));
    }
}

#[tokio::test]
async fn identity_snapshots_follow_account_switches_and_reject_another_server() {
    let account_root = tempfile::tempdir().unwrap();
    let registry = LibraryRegistry::open(account_root.path().to_string_lossy()).unwrap();
    let server: Url = "https://example.com".parse().unwrap();
    let account = AccountSession::load(registry, server.clone()).unwrap();
    let session = |user: &str, token: char| Session::try_new(server.clone(), user.into(), format!("{user}@example.com"), token.to_string().repeat(43), i64::MAX - 1, "r".repeat(43), i64::MAX).unwrap();
    account.set(session("first", 'a')).unwrap();
    let capability = LibraryAccount::new(&account);
    let (_root, mut sync) = fixture(server.clone(), capability).await;
    let updates = sync.events.subscribe();
    assert_eq!(updates.try_recv().unwrap(), LibraryUpdate::BookFileActivity(BookFileActivity::Idle));
    let watermark = sync.database.run(move |database| database.sync_outbox_watermark()).await.unwrap();
    let first_credentials = sync.account.require_session().await.unwrap();
    account.set(session("second", 'b')).unwrap();
    let second_credentials = sync.account.require_session().await.unwrap();
    assert_eq!(first_credentials.token(), "a".repeat(43));
    assert_eq!(second_credentials.token(), "b".repeat(43));
    assert_eq!(second_credentials.server_url(), &server);
    sync.server_url = "https://other.example".parse().unwrap();
    for outbox_only in [false, true] {
        let result = if outbox_only { sync.drain_outbox().await } else { sync.synchronize().await };
        let error = result.unwrap_err();
        assert!(error.to_string().contains("account belongs to another server"));
    }
    assert!(updates.try_recv().is_err());
    assert_eq!(sync.database.run(move |database| database.sync_outbox_watermark()).await.unwrap(), watermark);
    assert_eq!(sync.database.run(move |database| database.stored_sync_status()).await.unwrap().last_synced_at, Some(123));
    account.take().unwrap();
    assert!(sync.account.require_session().await.is_err());
}

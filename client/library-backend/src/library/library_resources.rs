//! Stable services, notifications, and reader resources for one open library.
//!
//! The registry resolves storage and account policy before opening resources.
//! Folder changes close these resources and open a fresh library.

use super::events::LibraryEvents;
use super::requests::LibraryRequests;
use crate::asset_store::AssetStore;
use crate::enrichment::{CoverClient, MetadataClient};
use crate::{BookId, DirId, LibraryError, LibraryId};
use account_client::Url;
use account_contract::LibraryStorage;
use cpu_contract::CpuHost;
use library_database::DatabaseClient;
use library_services::account::LibraryAccount;
use std::sync::Arc;
#[cfg(any(target_arch = "wasm32", feature = "watcher"))]
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use tokio::sync::RwLock;

/// Storage policy and host services needed to open a library.
/// The registry resolves these values before constructing backend resources.
pub struct LibraryOpenOptions {
    pub id: LibraryId,
    pub root: String,
    pub database_locator: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub assets_locator: String,
    pub default_sync_server_url: Url,
    pub metadata_server_url: String,
    pub storage: LibraryStorage,
    pub reset_cloud_presence: bool,
    /// Discard local file observations after recovering a storage root.
    #[cfg(not(target_arch = "wasm32"))]
    pub reset_local_presence: bool,
    pub account: LibraryAccount,
    pub cpu: Arc<dyn CpuHost>,
    #[cfg(not(target_arch = "wasm32"))]
    pub root_failures: Option<async_channel::Sender<LibraryId>>,
}

pub(crate) struct LibraryResources {
    pub(crate) id: LibraryId,
    pub(crate) database: DatabaseClient,
    pub(crate) http_client: reqwest::Client,
    pub(crate) replica_id: sync_common::ReplicaId,
    pub(crate) server_url: Url,
    pub(crate) exchange: tokio::sync::Mutex<()>,
    pub(crate) asset_storage_enabled: AtomicBool,
    pub(crate) metadata: MetadataClient,
    pub(crate) cover_client: CoverClient,
    /// Publishes committed state to UI observers.
    pub(crate) events: LibraryEvents,
    pub(crate) requests: Arc<LibraryRequests>,
    #[cfg(target_arch = "wasm32")]
    pub(super) books: Mutex<super::book::browser::BookResources>,
    /// Immutable store identity; publication uses its explicit short-lived gate.
    pub(crate) storage: AssetStore,
    /// Policy changes drain active evictions without reserving library state.
    pub(crate) evictions: RwLock<()>,
    /// File snapshots share access; root replacement exclusively drains them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) file_access: RwLock<()>,
    pub(crate) upload_quota_blocked: AtomicBool,
    pub(crate) account: LibraryAccount,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) root_failures: Option<async_channel::Sender<LibraryId>>,
    pub(crate) cpu: Arc<dyn CpuHost>,
    /// Local filesystem discovery and inspection.
    pub(crate) scanning: AtomicBool,
    #[cfg(all(feature = "watcher", not(target_arch = "wasm32")))]
    pub(crate) watcher: Mutex<Option<super::import::watcher::FolderWatcher>>,
}

impl LibraryResources {
    pub(crate) async fn finish_file_changes(&self, books: Vec<BookId>, directories: Vec<DirId>, all: bool) -> Result<(), LibraryError> {
        let (completed, result) = crate::placement::finish_file_changes(&self.storage, &self.database, &self.events, books, &directories, all).await;
        self.requests.request_sync(false, completed, result.is_err());
        result
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn open_assets(root: String, assets_locator: String) -> Result<AssetStore, LibraryError> {
        client_platform_runtime::executor::run_blocking(move || AssetStore::open(&root, std::path::Path::new(&assets_locator))).await?.map_err(LibraryError::from)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn watch_root(&self, assets: &AssetStore) {
        if let Some(failures) = self.root_failures.clone() {
            let id = self.id;
            assets.on_root_unavailable(move || {
                let _ = failures.try_send(id);
            });
        }
    }

    pub(crate) async fn open(options: LibraryOpenOptions) -> Result<Self, LibraryError> {
        // Open and initialize storage before sharing its storage publication lock.
        let database = DatabaseClient::open(&options.database_locator).await?;
        let cpu = options.cpu;
        #[cfg(not(target_arch = "wasm32"))]
        let assets = Self::open_assets(options.root.clone(), options.assets_locator.clone()).await?;
        #[cfg(target_arch = "wasm32")]
        let assets = crate::asset_store::open(&options.root, cpu.clone())?;
        // `DatabaseClient::open` already configured the connection (pragmas, sync
        // functions) internally.
        database.run(|database| database.initialize_library_deferred_taxonomy()).await?;
        let events = LibraryEvents::new();
        let owned_storage = options.storage.clone();
        let owned_reset_cloud_presence = options.reset_cloud_presence;
        database.run(move |database| database.set_storage_policy(&owned_storage, owned_reset_cloud_presence)).await?;
        let storage = assets;
        let http_client = http_response::client();
        let replica_id = database.run(|database| database.replica_id()).await?.ok_or("library database has not been initialized")?;
        let metadata = MetadataClient::new(&options.metadata_server_url)?;
        let library = Self {
            database,
            id: options.id,
            http_client,
            replica_id,
            server_url: options.default_sync_server_url,
            exchange: tokio::sync::Mutex::new(()),
            asset_storage_enabled: AtomicBool::new(options.storage.uses_bokheim_assets()),
            metadata,
            cover_client: CoverClient::default(),
            storage,
            evictions: RwLock::new(()),
            #[cfg(not(target_arch = "wasm32"))]
            file_access: RwLock::new(()),
            events,
            requests: Arc::new(LibraryRequests::new()),
            #[cfg(target_arch = "wasm32")]
            books: Mutex::default(),
            upload_quota_blocked: AtomicBool::new(false),
            account: options.account,
            #[cfg(not(target_arch = "wasm32"))]
            root_failures: options.root_failures,
            cpu,
            scanning: AtomicBool::new(false),
            #[cfg(all(feature = "watcher", not(target_arch = "wasm32")))]
            watcher: Mutex::new(None),
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            if options.reset_local_presence {
                library.reset_local_storage().await?;
            }
            library.watch_root(&library.storage);
        }
        Ok(library)
    }

    /// Discard file observations and notify affected books after the database
    /// reset succeeds, before this library admits callers or workers.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn reset_local_storage(&self) -> Result<(), LibraryError> {
        for hash in self.database.run(move |database| database.reset_local_storage()).await? {
            self.events.local_book_removed(hash);
        }
        Ok(())
    }
}

impl Drop for LibraryResources {
    fn drop(&mut self) {
        self.events.close();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use crate::library::lifecycle::concurrency_tests::fixture;
    use library_model::ROOT_DIR_ID;

    #[tokio::test]
    async fn reopening_library_keeps_a_committed_move_when_cleanup_was_interrupted() {
        use library_files::import_move::ImportMove;
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let original = tempfile::tempdir().unwrap();
        let source = original.path().join("book.epub");
        fs::write(&source, include_bytes!("../../tests/fixtures/cloud-cover.epub")).unwrap();
        let (service, handle) = fixture(root.path(), "http://127.0.0.1:1".parse().unwrap()).await;
        let moved = service.move_book_from_path(ROOT_DIR_ID, &source).await.unwrap();
        let owned_hash = moved.book_id;
        let name = service.database.run(move |database| database.transfer_destination_name(&owned_hash, &ROOT_DIR_ID)).await.unwrap().unwrap();
        let destination = root.path().join(name).canonicalize().unwrap();
        // A completed direct rename remains published when its owner is dropped.
        fs::rename(&destination, &source).unwrap();
        let source_move = ImportMove::prepare(&source).unwrap();
        let (published, cleanup) = source_move.publish(root.path(), &[], &mut |_, _| {}).unwrap();
        assert_eq!(published, destination);
        drop(cleanup);
        drop(service);
        drop(handle);
        let (service, _handle) = fixture(root.path(), "http://127.0.0.1:1".parse().unwrap()).await;
        assert!(!source.exists());
        assert!(destination.is_file());
        assert_eq!(service.database.run(move |database| database.book_count()).await.unwrap(), 1);
    }
}

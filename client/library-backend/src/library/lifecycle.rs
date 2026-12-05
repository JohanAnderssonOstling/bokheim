//! Drain and close one library before moving or recovering its folder.

#[cfg(not(target_arch = "wasm32"))]
use super::LibraryHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::LibraryError;
#[cfg(not(target_arch = "wasm32"))]
use library_model::LibraryBusyReason;

#[cfg(not(target_arch = "wasm32"))]
impl LibraryHandle {
    /// Accepted imports finish before closure. Then drain foreground file work,
    /// cancelled workers' blocking calls, and queued database writes in order.
    /// This handle remains closed; management opens a fresh library afterwards.
    pub async fn close_for_root_change(&self, reason: LibraryBusyReason) -> Result<String, LibraryError> {
        let resources = &self.owner.resources;
        let _activity = resources.events.start_activity(Some(reason));
        let imports = self.owner.imports.lock().expect("library import queue").finish();
        if let Some(imports) = imports {
            let _ = imports.await;
        }
        self.shutdown();
        let _files = resources.file_access.write().await;
        let _publication = resources.storage.lock_publication().await;
        let storage = &resources.storage;
        let _root = storage.lock_root_exclusive().await;
        resources.database.run(|_| Ok(())).await?;
        storage.retire();
        Ok(storage.native_storage_identity().to_owned())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "concurrency_tests.rs"]
pub(super) mod concurrency_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "transfer_tests.rs"]
mod transfer_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "browser_tests.rs"]
mod browser_tests;

#[cfg(all(test, feature = "watcher", not(target_arch = "wasm32")))]
mod watcher_recovery_tests {
    use crate::library::import::watcher::watch;

    #[test]
    fn watcher_can_register_after_library_folder_appears() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("library");
        let scan = std::sync::Arc::new(crate::library::requests::LibraryRequests::new());
        assert!(watch(&root, scan.clone()).is_err());
        std::fs::create_dir(&root).unwrap();
        assert!(watch(&root, scan).is_ok());
    }
}

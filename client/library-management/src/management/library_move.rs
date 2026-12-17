//! Library relocation and direct cleanup of the previous root.

use client_platform_runtime::filesystem as fs;

use super::LibraryService;
use crate::ManagementError;
use crate::executor;
use library_database::Database;
use library_files::AssetStore;
use library_files::library_move::{MovePlan, book_checksum, checked_path, cleanup_root_matches, stored_relative_path};
use library_model::{LibraryBusyReason, LibraryId};
use library_registry::LibraryEntry;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn relative_path(path: &str) -> &Path {
    Path::new(path.trim_start_matches('/'))
}

impl LibraryService {
    pub async fn move_library(self: &Arc<Self>, id: LibraryId, destination: String) -> Result<LibraryEntry, ManagementError> {
        let _location = self.config.library_location_lock.lock().await;
        let _opening = self.opening.lock().await;
        let _storage_change = self.config.storage_change_lock.lock().await;
        let entry = self.entry(&id).await?;
        // Validate before pausing file work or writing anything to either root.
        let source = PathBuf::from(entry.storage_locator());
        let source_path = source.clone();
        let destination = PathBuf::from(destination);
        let destination = self.config.registry.access(move |registry| registry.validate_move_destination(id, source_path, destination)).await?;
        let source_root = source.clone();
        let handle = self.handle(&id)?;
        let identity = handle.close_for_root_change(LibraryBusyReason::MovingLibrary).await?;
        self.retire(&id);
        let backend = self.clone();
        let moved = executor::run_blocking(move || backend.move_library_files(id, source, destination, identity)).await.and_then(|result| result);
        // Reopen the committed root, or the original root if preparation failed.
        // Retain source files until the destination has opened successfully.
        // If the registry committed but the database commit failed, rescan
        // instead of trusting evidence for paths in the original folder.
        let reset_local_presence = moved.is_err() && self.entry(&id).await.is_ok_and(|entry| Path::new(entry.storage_locator()) != source_root);
        let reopened = self.open_handle(id, reset_local_presence).await;
        self.config.library_list_changed.send_replace(());
        if reopened.is_err() {
            let _ = self.config.root_failures.try_send(id);
        }
        let result = match (moved, reopened) {
            (Ok(cleanup), Ok(_)) => {
                let backend = self.clone();
                executor::run_blocking(move || backend.finish_library_move_cleanup(cleanup)).await.and_then(|result| result)
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        };
        if let Err(error) = result {
            let context = if self.entry(&id).await.is_ok_and(|entry| Path::new(entry.storage_locator()) == source_root) {
                "Library move preparation failed. The original library was retained; retry this destination or select a different folder."
            } else {
                "The library moved, but reopening or source cleanup failed. Check the destination and any files retained in the original folder."
            };
            log::warn!("{context}: {error}");
            return Err(error);
        }
        self.entry(&id).await
    }

    fn move_library_files(&self, id: LibraryId, source: PathBuf, destination: PathBuf, active_identity: String) -> Result<MoveCleanup, ManagementError> {
        self.config.registry.validate_move_destination(id, source.clone(), destination.clone())?;
        let database = self.config.registry.library_database_locator(&id, source.to_string_lossy().as_ref());
        let db = Database::open(&database)?;
        let directory_ids = db.registered_library_directory_ids()?;
        if !cleanup_root_matches(&source, &active_identity, id)? {
            return Err("source storage changed before the move; original files were retained".into());
        }
        #[cfg(target_os = "android")]
        fs::recover_document_tree(&source)?;
        let mut plan = MovePlan::prepare(source.clone(), destination.clone())?;
        let relocated_directories = plan.relocated_directories(&directory_ids)?;
        let destination_assets = AssetStore::open(destination.to_string_lossy().as_ref(), Path::new(&self.config.registry.library_assets_locator(&id)), None)?;
        let transfer = plan.transfer(id, destination_assets.native_storage_identity().to_owned())?;
        plan.validate_commit()?;
        let mut relocated_files = Vec::new();
        for (book, relative) in db.registered_library_files()? {
            let path = relative_path(relative.as_str());
            // The plan already inventories source bytes; absent placements stay remote-only.
            let Some(target) = plan.destination_for(path) else { continue };
            let original = checked_path(&source, path)?;
            let checksum = match plan.transferred_checksum(path) {
                Some(checksum) => checksum,
                None => book_checksum(&original)?,
            };
            // A merged audiobook can acquire extra tracks. Let the scanner
            // identify that new content rather than marking its old revision available.
            if !db.book_has_content_revision(book, checksum)? || (fs::is_dir(&original) && book_checksum(&checked_path(&destination, target)?)? != checksum) {
                continue;
            }
            relocated_files.push((relative.to_string(), stored_relative_path(target)?));
        }
        if !cleanup_root_matches(&source, &active_identity, id)? {
            return Err("source storage changed during the move; original files were retained".into());
        }
        db.relocate_native_root(&relocated_files, &relocated_directories, || {
            self.config.registry.commit_library_move(id, source.clone(), destination, active_identity.clone())?;
            // Once the registry selects this root, its copied files belong to it
            // even if the final database commit reports an error.
            transfer.commit();
            Ok(())
        })?;
        Ok(MoveCleanup { library: id, source_identity: active_identity, plan })
    }
}

struct MoveCleanup {
    library: LibraryId,
    source_identity: String,
    plan: MovePlan,
}

impl LibraryService {
    fn finish_library_move_cleanup(&self, cleanup: MoveCleanup) -> Result<(), ManagementError> {
        let root = cleanup.plan.source.clone();
        // Another instance may have registered the source during the move.
        if self.config.registry.entries()?.iter().any(|entry| {
            let live = Path::new(entry.storage_locator());
            live.starts_with(&root) || root.starts_with(live)
        }) {
            return Ok(());
        }
        if !fs::try_exists(&root)? {
            return Ok(());
        }
        cleanup.plan.cleanup_originals(|| if cleanup_root_matches(&root, &cleanup.source_identity, cleanup.library)? { Ok(()) } else { Err(io::Error::other("old storage changed; original files were retained")) })?;
        self.config.registry.retire_library_move_source(cleanup.library, root, cleanup.source_identity)?;
        Ok(())
    }
}

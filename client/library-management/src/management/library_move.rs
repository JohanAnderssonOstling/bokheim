//! Library relocation and direct cleanup of the previous root.

use client_platform_runtime::filesystem as fs;

use super::LibraryService;
use crate::ManagementError;
use crate::executor;
use content_address::BookId;
use library_database::Database;
use library_files::AssetStore;
use library_files::asset_store::BookLease;
use library_files::library_move::{MovePlan, book_checksum, checked_path, cleanup_root_matches, stored_relative_path};
use library_model::{LibraryBusyReason, LibraryId};
use library_registry::LibraryEntry;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn relative_path(path: &str) -> &Path {
    Path::new(path.trim_start_matches('/'))
}

/// Keep one exclusive guard per identity, even for books with several placements.
fn lease_books(assets: &AssetStore, books: impl IntoIterator<Item = BookId>, leases: &mut HashMap<BookId, BookLease>) -> Result<bool, ManagementError> {
    for book in books {
        if let Entry::Vacant(entry) = leases.entry(book) {
            let Some(lease) = assets.try_exclusive_lease(&book)? else { return Ok(false) };
            entry.insert(lease);
        }
    }
    Ok(true)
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
        let moved = executor::run_blocking(move || backend.move_library_files(id, source, destination, identity)).await.map_err(ManagementError::from).and_then(|result| result);
        // Reopen the committed root, or the original root if preparation failed.
        // Retain source files until the destination has opened successfully.
        // If the registry committed but the database commit failed, rescan
        // instead of trusting evidence for paths in the original folder.
        let reset_local_presence = moved.is_err() && self.entry(&id).await.is_ok_and(|entry| Path::new(entry.storage_locator()) != source_root);
        let reopened = self.open_handle(id, reset_local_presence).await;
        if reopened.is_err() {
            let _ = self.config.root_failures.try_send(id);
        }
        let result = match (moved, reopened) {
            (Ok(cleanup), Ok(_)) => {
                let backend = self.clone();
                executor::run_blocking(move || backend.finish_library_move_cleanup(cleanup)).await.map_err(ManagementError::from).and_then(|result| result)
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        };
        self.config.library_list_changed.send_replace(());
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
        // Check before opening the old store, which can create metadata.
        if !cleanup_root_matches(&source, &active_identity, id)? {
            return Err("source storage changed before the move; original files were retained".into());
        }
        let assets = AssetStore::open(source.to_string_lossy().as_ref(), Path::new(&self.config.registry.library_assets_locator(&id)))?;
        if assets.native_storage_identity() != active_identity {
            return Err("source storage changed before the move; original files were retained".into());
        }
        let mut inventory = Vec::new();
        let mut leases = HashMap::new();
        for (book, relative) in db.registered_library_files()? {
            // Remote-only placements have no source bytes to protect.
            let path = checked_path(&source, relative_path(relative.as_str()))?;
            if !fs::try_exists(path)? {
                continue;
            }
            if !lease_books(&assets, [book], &mut leases)? {
                return Err("a book is in use; close it and retry moving the library".into());
            }
            inventory.push((book, relative));
        }
        let mut plan = MovePlan::prepare(source.clone(), destination.clone())?;
        let relocated_directories = plan.relocated_directories(&directory_ids)?;
        // Serialize against an independently running instance using this destination.
        let destination_assets = AssetStore::open(destination.to_string_lossy().as_ref(), Path::new(&self.config.registry.library_assets_locator(&id)))?;
        let mut destination_leases = HashMap::new();
        if !lease_books(&destination_assets, leases.keys().copied(), &mut destination_leases)? {
            return Err("a destination book is in use; retry the library move".into());
        }
        let transfer = plan.transfer(id, destination_assets.native_storage_identity().to_owned())?;
        plan.validate_commit()?;
        let mut relocated_files = Vec::new();
        for (book, relative) in inventory {
            let path = relative_path(relative.as_str());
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
            destination_assets.remember_local_content(book, checksum)?;
            relocated_files.push((relative.to_string(), stored_relative_path(target)?));
        }
        if !assets.root_available() {
            return Err("source storage changed during the move; original files were retained".into());
        }
        db.relocate_native_root(&relocated_files, &relocated_directories, || {
            self.config.registry.commit_library_move(id, source.clone(), destination, active_identity.clone())?;
            // Once the registry selects this root, its copied files belong to it
            // even if the final database commit reports an error.
            transfer.commit();
            Ok(())
        })?;
        Ok(MoveCleanup { library: id, source_identity: active_identity, _leases: leases, plan })
    }
}

struct MoveCleanup {
    library: LibraryId,
    source_identity: String,
    // Retain exclusive source leases through reopening and cleanup.
    _leases: HashMap<BookId, BookLease>,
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
        if !cleanup_root_matches(&root, &cleanup.source_identity, cleanup.library)? {
            return Err("source storage changed; original files were retained".into());
        }
        cleanup.plan.cleanup_originals(|| if cleanup_root_matches(&root, &cleanup.source_identity, cleanup.library)? { Ok(()) } else { Err(io::Error::other("old storage changed; original files were retained")) })?;
        self.config.registry.retire_library_move_source(cleanup.library, root, cleanup.source_identity)?;
        Ok(())
    }
}

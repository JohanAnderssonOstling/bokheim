//! Database-backed placement policy.
//!
//! `library-files` owns concrete storage operations; this module owns the
//! SQLite state transitions that decide which operations are required.
use crate::LibraryError;
use content_address::BookId;
use library_database::DatabaseClient;
use library_files::AssetStore;
use library_files::asset_store::{PublishedStagedBook, StagedBook};
use library_model::{DirId, RelativeBookPath};
use library_services::events::LibraryEvents;

/// Remove local bytes before acknowledging eviction, so storage failures leave
/// availability intact and the same operation can be retried.
pub async fn evict_local_book(assets: &AssetStore, database: &DatabaseClient, hash: &BookId) -> Result<bool, LibraryError> {
    let hash = *hash;
    // Refuse eviction before touching the files that an unfinished upload needs.
    if !database.run(move |database| database.check_local_book_eviction(&hash)).await? {
        return Ok(false);
    }
    let lease = assets.try_exclusive_lease(&hash)?.ok_or("book is currently in use; close it and retry removing the download")?;
    let paths = database.run(move |database| database.book_paths(&hash)).await?;
    // Deletion returns the lease so it also covers the metadata update.
    let _lease = assets.evict_book_files(hash, paths, lease).await?;
    database.run(move |database| database.evict_local_book(&hash)).await.map_err(LibraryError::from)
}

#[cfg(not(target_arch = "wasm32"))]
mod native;

/// Complete physical changes inside the command or synchronization batch.
/// Acquires the publication gate internally; the caller must not already hold it.
pub async fn finish_file_changes(storage: &AssetStore, database: &DatabaseClient, events: &LibraryEvents, mut books: Vec<BookId>, _directories: &[DirId], all: bool) -> (Vec<BookId>, Result<(), LibraryError>) {
    // Keep completed identities even when a later file operation fails.
    #[cfg(not(target_arch = "wasm32"))]
    let mut completed = Vec::new();
    #[cfg(target_arch = "wasm32")]
    let completed = Vec::new();
    let result = async {
        #[cfg(not(target_arch = "wasm32"))]
        let directories = {
            let result = native::reconcile_changes(storage, database, (!all).then(|| books.clone()), _directories, &mut completed).await;
            if !completed.is_empty() || result.as_ref().is_ok_and(|directories| !directories.is_empty()) {
                events.contents_changed();
            }
            result?
        };
        books.extend(completed.iter().copied());
        books.sort_unstable();
        books.dedup();
        purge_books(storage, database, &books).await?;
        #[cfg(not(target_arch = "wasm32"))]
        native::purge_directories(storage, database, (!all).then_some(directories.as_slice())).await?;
        #[cfg(target_arch = "wasm32")]
        let _ = (all, events);
        database.run(|database| database.prune_text_index(None)).await?;
        #[cfg(not(target_arch = "wasm32"))]
        if database.run(move |database| Ok(!database.native_file_work((!all).then_some(books.as_slice()))?.is_empty() || database.native_directory_changes()?.iter().any(|id| all || directories.contains(id)))).await? {
            return Err(LibraryError::from("file changes are unfinished; they will resume with the next sync"));
        }
        Ok(())
    }
    .await;
    (completed, result)
}

/// The command or incoming batch supplies affected identities directly.
async fn purge_books(assets: &AssetStore, database: &DatabaseClient, books: &[BookId]) -> Result<(), LibraryError> {
    if books.is_empty() {
        return Ok(());
    }
    let books = books.to_vec();
    let books = database.run(move |database| database.retired_books(&books)).await?;
    for hash in books {
        let _publication = assets.lock_publication().await;
        if database.run(move |database| Ok(database.retired_books(&[hash])?.is_empty())).await? {
            continue;
        }
        let lease = assets.try_exclusive_lease(&hash)?.ok_or("book is in use; purge will finish in the next batch")?;
        if !database.run(move |database| database.book_paths(&hash)).await?.is_empty() {
            return Err(LibraryError::from("book files must finish moving before purging assets"));
        }
        let _lease = assets.purge_book_assets(hash, lease).await?;
    }
    Ok(())
}

/// Repair one book against the caller's storage snapshot, for example before opening it.
pub async fn run_file_jobs_for(assets: &AssetStore, database: &DatabaseClient, hash: &BookId) -> Result<(), LibraryError> {
    #[cfg(not(target_arch = "wasm32"))]
    native::reconcile_changes(assets, database, Some(vec![*hash]), &[], &mut Vec::new()).await?;
    #[cfg(target_arch = "wasm32")]
    let _ = (assets, database, hash);
    Ok(())
}

/// Recover a set of destinations together, visiting shared ancestors once.
#[cfg(not(target_arch = "wasm32"))]
pub async fn prepare_directories(assets: &AssetStore, database: &DatabaseClient, ids: &[DirId]) -> Result<(), LibraryError> {
    if ids.is_empty() {
        return Ok(());
    }
    native::reconcile_directories(assets, database, ids, false).await.map(|_| ())
}

#[cfg(not(target_arch = "wasm32"))]
async fn import_path(assets: &AssetStore, database: &DatabaseClient, parent: DirId, name: &str) -> Result<RelativeBookPath, LibraryError> {
    prepare_directories(assets, database, &[parent]).await?;
    database
        .run({
            let name = (name).to_owned();
            move |database| database.native_book_path(parent, &name)
        })
        .await?
        .ok_or_else(|| LibraryError::from("prepared directory no longer exists"))
}

/// Resolve placement policy before handing raw import bytes to storage.
pub async fn stage_import(assets: &AssetStore, database: &DatabaseClient, parent: DirId, name: &str, source: Box<dyn std::io::Read + Send>) -> Result<StagedBook, LibraryError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let relative = import_path(assets, database, parent, name).await?;
        Ok(assets.stage_book(relative, source).await?)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (database, parent);
        Ok(assets.stage_book(RelativeBookPath::parse(name)?, source).await?)
    }
}

/// Resolve the destination again after inspection, then publish the bytes.
pub async fn publish_import(assets: &AssetStore, database: &DatabaseClient, parent: DirId, name: &str, staged: StagedBook, audiobook_archive: bool) -> Result<PublishedStagedBook, LibraryError> {
    #[cfg(not(target_arch = "wasm32"))]
    let (relative, occupied) = (import_path(assets, database, parent, name).await?, database.run(move |database| database.shared_occupied_file_names(&parent)).await?);
    #[cfg(target_arch = "wasm32")]
    let (relative, occupied) = {
        let _ = (database, parent);
        (RelativeBookPath::parse(name)?, Vec::new())
    };
    Ok(assets.publish_import(staged, relative, occupied, audiobook_archive).await?)
}

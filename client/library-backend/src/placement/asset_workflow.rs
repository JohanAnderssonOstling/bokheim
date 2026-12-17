//! Database-backed placement policy.
//!
//! `library-files` owns concrete storage operations; this module owns the
//! SQLite state transitions that decide which operations are required.
use crate::LibraryError;
use crate::database::LibraryDatabase;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::executor::{run_blocking, storage_cleanup};
use content_address::BookId;
#[cfg(not(target_arch = "wasm32"))]
use content_address::ContentHash;
#[cfg(not(target_arch = "wasm32"))]
use library_database::{Database, DatabaseError, NativeBookSnapshot};
use library_files::AssetStore;
#[cfg(not(target_arch = "wasm32"))]
use library_files::asset_store::PublishedStagedBook;
use library_files::asset_store::StagedBook;
#[cfg(not(target_arch = "wasm32"))]
use library_model::ROOT_DIR_ID;
use library_model::{DirId, RelativeBookPath};

#[cfg(not(target_arch = "wasm32"))]
mod native;

/// Limit interactive work to its books or folders. Recovery visits all pending work.
pub enum FileScope {
    #[cfg(not(target_arch = "wasm32"))]
    Directories(Vec<DirId>),
    Books(Vec<BookId>, Vec<DirId>),
    All,
}

/// Complete physical changes and report completed books even on partial failure.
pub async fn finish_file_changes(_storage: &AssetStore, database: &LibraryDatabase, scope: FileScope) -> (Vec<BookId>, Result<(), LibraryError>) {
    let (books, _requested, _directories_only) = match scope {
        #[cfg(not(target_arch = "wasm32"))]
        FileScope::Directories(directories) => (Some(Vec::new()), directories, true),
        FileScope::Books(books, directories) => (Some(books), directories, false),
        FileScope::All => (None, Vec::new(), false),
    };
    #[allow(unused_mut)]
    let mut completed = Vec::new();
    let result = async {
        #[cfg(not(target_arch = "wasm32"))]
        let (directories, books) = {
            let mut requested = _requested;
            if let Some(books) = books.as_ref().filter(|_| !_directories_only) {
                let books = books.clone();
                requested.extend(database.query(move |database| Ok(database.native_file_work(Some(&books))?.into_iter().flat_map(|snapshot| snapshot.destinations.into_iter().map(|(directory, _)| directory)).collect::<Vec<_>>())).await?);
            }
            requested.retain(|id| *id != ROOT_DIR_ID);
            let directories = native::reconcile_directories(_storage, database, &requested, books.is_none(), false).await?;
            if _directories_only {
                return Ok(());
            }
            let changed_directories = directories.clone();
            let (scope, jobs) = database
                .run(move |database| {
                    let scope = books.map(|books| database.file_change_scope(books, changed_directories).map(|scope| scope.0)).transpose()?;
                    let jobs = database.native_file_work(scope.as_deref())?;
                    Ok((scope, jobs))
                })
                .await?;
            let mut failure = None;
            for snapshot in jobs {
                let book = snapshot.book_id;
                match native::apply_file_work(_storage, database, snapshot).await {
                    Ok(()) => completed.push(book),
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
                tokio::task::yield_now().await;
            }
            if let Some(error) = failure {
                return Err(error);
            }
            (directories, scope)
        };
        #[cfg(not(target_arch = "wasm32"))]
        cleanup_books(_storage, database, books.as_deref()).await?;
        #[cfg(not(target_arch = "wasm32"))]
        native::purge_directories(_storage, database, books.as_ref().map(|_| directories.as_slice())).await?;
        loop {
            let scope = books.clone();
            if !database.run(move |database| database.prune_text_index(scope.as_deref())).await? {
                break;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if database
            .query(move |database| {
                if !database.native_file_work(books.as_deref())?.is_empty() || database.native_directory_changes()?.iter().any(|id| books.is_none() || directories.contains(id)) {
                    return Ok(true);
                }
                Ok(!database.pending_book_cleanup(books.as_deref())?.is_empty())
            })
            .await?
        {
            return Err(LibraryError::from("file changes are unfinished; they will resume with the next sync"));
        }
        Ok(())
    }
    .await;
    (completed, result)
}

/// Materialize the selected download folder and its ancestors, then read the current layout.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn prepare_book_download(assets: &AssetStore, database: &LibraryDatabase, book: BookId) -> Result<Option<NativeBookSnapshot>, LibraryError> {
    let Some(snapshot) = database.run(move |database| database.book_download_snapshot(&book, None)).await? else { return Ok(None) };
    let _root = assets.lock_root_shared().await;
    native::reconcile_directories(assets, database, &[snapshot.directory], false, true).await?;
    database.run(move |database| database.book_download_snapshot(&book, Some(snapshot.directory))).await
}

/// Prepare removal outside the worker, then detach and acknowledge in order.
#[cfg(not(target_arch = "wasm32"))]
async fn cleanup_books(assets: &AssetStore, database: &LibraryDatabase, books: Option<&[BookId]>) -> Result<(), LibraryError> {
    let books = books.map(<[BookId]>::to_vec);
    let pending = database.query(move |database| database.pending_book_cleanup(books.as_deref())).await?;
    for hash in pending {
        let Some(planned) = database.query(move |database| database.book_cleanup_paths(hash)).await? else { continue };
        if planned.0 && !planned.1.is_empty() {
            return Err(LibraryError::from("book file changes are unfinished; resume next batch"));
        }
        let root = assets.lock_root_shared().await;
        let storage = assets.clone();
        let paths = planned.1.clone();
        let (prepared, root) = run_blocking(move || (storage.prepare_book_removal(&paths), root)).await?;
        let prepared = prepared?;
        let storage = assets.clone();
        database
            .run(move |database| {
                let _root = root;
                database.complete_book_cleanup(hash, planned, || {
                    if !storage.root_available() {
                        return Err(DatabaseError::from("library storage is unavailable"));
                    }
                    prepared.publish().map_err(DatabaseError::from)
                })
            })
            .await?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn import_path(assets: &AssetStore, database: &LibraryDatabase, parent: DirId, name: &str) -> Result<RelativeBookPath, LibraryError> {
    finish_file_changes(assets, database, FileScope::Directories(vec![parent])).await.1?;
    database
        .query({
            let name = name.to_owned();
            move |database| database.native_book_path(parent, &name)
        })
        .await?
        .ok_or_else(|| LibraryError::from("prepared directory no longer exists"))
}

/// Resolve placement policy before handing raw import bytes to storage.
pub async fn stage_import(assets: &AssetStore, database: &LibraryDatabase, parent: DirId, name: &str, source: Box<dyn std::io::Read + Send>) -> Result<StagedBook, LibraryError> {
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

/// Destination policy shared by native copies and staged stream imports.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ImportDestination {
    parent: DirId,
    book: Option<BookId>,
    pub(crate) relative: RelativeBookPath,
}

#[cfg(not(target_arch = "wasm32"))]
impl ImportDestination {
    pub(crate) fn resolve(database: &Database, parent: DirId, name: String, checksum: ContentHash, book: Option<BookId>) -> Result<(Self, Vec<String>), DatabaseError> {
        let book = match book {
            Some(book) => Some(book),
            None => database.book_for_local_content(checksum)?,
        };
        let name = match book {
            Some(book) => database.transfer_destination_name(&book, &parent)?.unwrap_or(name),
            None => name,
        };
        let relative = database.native_book_path(parent, &name)?.ok_or("destination folder no longer exists")?;
        let destination = Self { parent, book, relative };
        let occupied = destination.occupied(database)?;
        Ok((destination, occupied))
    }

    pub(crate) fn occupied(&self, database: &Database) -> Result<Vec<String>, DatabaseError> {
        match self.book {
            Some(book) => database.native_file_names(book, self.parent),
            None => database.shared_occupied_file_names(&self.parent),
        }
    }

    pub(crate) fn validate(&self, database: &Database) -> Result<(), DatabaseError> {
        if database.native_book_path(self.parent, self.relative.file_name())?.as_ref() != Some(&self.relative) {
            return Err("destination folder changed during import; retry".into());
        }
        if let Some(book) = self.book {
            if database.transfer_destination_name(&book, &self.parent)?.is_some_and(|name| name != self.relative.file_name()) {
                return Err("book destination changed during import; retry".into());
            }
        }
        Ok(())
    }
}

/// Put staged bytes in their final location before book registration.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn publish_import_file(assets: &AssetStore, database: &LibraryDatabase, parent: DirId, name: &str, staged: StagedBook, audiobook: bool, book: Option<BookId>) -> Result<PublishedStagedBook, LibraryError> {
    finish_file_changes(assets, database, FileScope::Directories(vec![parent])).await.1?;
    let checksum = staged.byte_checksum();
    let name = name.to_owned();
    let (destination, occupied) = database.query(move |database| ImportDestination::resolve(database, parent, name, checksum, book)).await?;
    let store = assets.clone();
    let planned = destination.relative.clone();
    let root = assets.lock_root_shared().await;
    let (prepared, root) = run_blocking(move || (staged.prepare_publication(&store, &planned, &occupied, audiobook, &[]), root)).await?;
    let mut prepared = prepared?;
    let store = assets.clone();
    database
        .run(move |database| {
            let result = (|| {
                destination.validate(database)?;
                Ok(prepared.publish(&store, &destination.occupied(database)?)?)
            })();
            storage_cleanup(move || {
                let _root = root;
                drop(prepared);
            });
            result
        })
        .await
}

//! Catalog, reader-library, filesystem, and selected-file imports.

use super::{LibraryHandle, LibraryResources};
use crate::{BookId, DirId, LibraryError};
use client_platform_runtime::executor::BackendSend;
use library_model::{BookSource, CardKey, ImportProgress, LibraryBusyReason};
use std::{future::Future, sync::Arc};

pub(crate) mod operation;
pub use operation::{ImportOperation, ImportReport, ImportState};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod browser;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod filesystem_scan;
pub(crate) mod queue;
#[cfg(all(feature = "watcher", not(target_arch = "wasm32")))]
pub(super) mod watcher;

impl LibraryHandle {
    /// Import within the caller's accepted task, retaining storage access and
    /// activity reporting until the operation completes.
    pub(super) async fn run_import<T, F: Future<Output = Result<T, LibraryError>>>(&self, operation: impl FnOnce(Arc<LibraryResources>) -> F) -> Result<T, LibraryError> {
        self.run_io(async {
            let library = self.owner.resources.clone();
            let _activity = library.events.start_activity(Some(LibraryBusyReason::Importing));
            let _storage = self.storage().await?;
            operation(library).await
        })
        .await
    }

    /// Add a card's source to this library, or return its existing local book.
    pub(crate) async fn import_book_source(&self, parent_id: DirId, source: BookSource, progress: impl Fn(ImportProgress) + BackendSend + Sync + 'static) -> Result<BookId, LibraryError> {
        let (entry, external) = match source {
            BookSource::Library { book_id } => return Ok(book_id),
            BookSource::Catalog { book_id } => (CardKey::from(book_id), false),
            BookSource::ExternalCatalog { entry, downloadable: true } => (entry, true),
            BookSource::ExternalCatalog { downloadable: false, .. } => return Err(LibraryError::from("this book is read on its source website")),
        };
        self.run_import(move |library| async move {
            let book = library
                .database
                .run(move |_database| library_database::catalog::entry(entry))
                .await?
                .filter(|book| book.hash.is_none() == external)
                .ok_or_else(|| LibraryError::from(operation_failure::OperationError::classified(operation_failure::Failure::NotFound, if external { "the audiobook is not in the catalog" } else { "the book is not in the catalog" })))?;
            match book.hash {
                Some(hash) => {
                    let bytes = library_catalog::download_book_with_progress(hash, &progress).await?;
                    library.import_catalog_download(parent_id, book, bytes).await
                }
                None => {
                    #[cfg(not(target_arch = "wasm32"))]
                    let reader = {
                        let assets = &library.storage;
                        let _root = assets.lock_root_shared().await;
                        let root = assets.native_library_root();
                        let staging_root = if client_platform_runtime::filesystem::is_document_path(root) { library.database.path().parent().ok_or_else(|| LibraryError::from("library database has no parent directory"))? } else { root };
                        let file = library_catalog::download_audiobook_file_with_progress(entry, staging_root, &progress).await?;
                        // Unlink while the root is pinned, then pass the open file to
                        // import. A later root move cannot strand a temporary pathname.
                        let reader = file.into_file();
                        drop(_root);
                        reader
                    };
                    #[cfg(target_arch = "wasm32")]
                    let reader = {
                        let name = format!("assets/{}/book/catalog-download", library.id);
                        library_catalog::download_audiobook_reader_with_progress(entry, &name, &progress).await?
                    };
                    library.import_catalog_reader(parent_id, book, Box::new(reader)).await
                }
            }
        })
        .await
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn import_paths(&self, parent_id: DirId, paths: Vec<std::path::PathBuf>, moving: bool) -> Result<Vec<crate::ImportFailure>, LibraryError> {
        self.run_import(move |library| async move { Ok(library.import_paths(parent_id, paths, moving).await?) }).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn import_stored_book(&self, parent_id: DirId, file_name: String, location: std::path::PathBuf) -> Result<crate::BookId, LibraryError> {
        self.run_import(move |library| async move { Ok(library.import_stored_book(parent_id, file_name, location).await?.book_id) }).await
    }
}

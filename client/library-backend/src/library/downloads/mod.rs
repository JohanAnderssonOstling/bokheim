//! Download requests and downloaded-copy eviction.
use crate::placement::FileScope;

mod browse;

pub use browse::LibraryDownloadReview;

use super::{LibraryHandle, LibraryResources};
use crate::asset_store::AssetStore;
use crate::database::LibraryDatabase;
use crate::{executor, BookId, DirId, DownloadState, LibraryError};
use library_model::{BookDownloadStatus, BrowseLocation, LibraryBrowseQuery, LibraryBusyReason, LibraryUpdate};
use std::sync::atomic::Ordering;

impl LibraryResources {
    pub(crate) async fn current_download_state(&self, storage: &AssetStore, book_id: BookId) -> Result<DownloadState, LibraryError> {
        let durable = persistent_download_state(&self.database, storage, book_id).await?;
        Ok(if durable == DownloadState::Downloaded { durable } else { self.events.download_state(&book_id).unwrap_or(durable) })
    }

    pub(crate) async fn queue_download(&self, storage: &AssetStore, book_id: BookId) -> Result<DownloadState, LibraryError> {
        let state = self.current_download_state(storage, book_id).await?;
        if state != DownloadState::NotDownloaded {
            if state == DownloadState::Downloaded {
                self.events.publish(LibraryUpdate::Download(BookDownloadStatus::new(book_id, state.clone())));
            }
            return Ok(state);
        }
        if self.account.session().await.ok().flatten().is_none() {
            return Err(LibraryError::from("sign in before downloading this book"));
        }
        self.request_downloads(&[book_id])?;
        Ok(DownloadState::Queued)
    }
}

impl LibraryHandle {
    /// Local copies can be removed only while their owning cloud account is available.
    pub fn can_remove_downloads(&self) -> bool {
        !self.is_closed() && self.owner.resources.asset_storage_enabled() && self.owner.resources.account.current().is_ok_and(|session| session.is_some())
    }

    pub async fn download_state(&self, book_id: BookId) -> Result<DownloadState, LibraryError> {
        executor::with_io_context(async {
            let library = &self.owner.resources;
            let storage = self.storage().await?;
            library.current_download_state(&storage, book_id).await
        })
        .await
    }

    pub async fn download_book(&self, book_id: BookId) -> Result<DownloadState, LibraryError> {
        executor::with_io_context(async {
            let library = &self.owner.resources;
            let storage = self.storage().await?;
            library.queue_download(&storage, book_id).await
        })
        .await
    }

    pub async fn download_browse(&self, query: LibraryBrowseQuery) -> Result<(), LibraryError> {
        executor::with_io_context(async {
            let library = &self.owner.resources;
            let _storage = self.storage().await?;
            library.queue_browse_downloads(query).await
        })
        .await
    }

    pub async fn cloud_quota_books(&self) -> Result<Vec<library_model::CloudQuotaBook>, LibraryError> {
        self.database().query(move |database| database.cloud_quota_books()).await
    }

    pub async fn remove_local_book_copy(&self, book_id: BookId) -> Result<DownloadState, LibraryError> {
        executor::with_io_context(async {
            let storage = self.storage().await?;
            let library = &self.owner.resources;
            library.remove_local_book_copy(&storage, book_id).await
        })
        .await
    }

    /// Remove downloads in this folder and its subfolders, retaining library entries.
    /// Books without a server copy keep their files.
    pub async fn evict_folder_downloads(&self, directory_id: DirId) -> Result<usize, LibraryError> {
        let query =
            LibraryBrowseQuery { location: BrowseLocation::Folder(directory_id), search: String::new(), file_types: Vec::new(), chip_sort: Default::default(), book_sort: Default::default(), languages: Vec::new(), hide_finished: false, downloaded_only: false };
        self.evict_browse_downloads(query).await
    }

    pub async fn evict_browse_downloads(&self, query: LibraryBrowseQuery) -> Result<usize, LibraryError> {
        executor::with_io_context(async {
            let _storage = self.storage().await?;
            let library = &self.owner.resources;
            library.evict_browse_downloads(query).await
        })
        .await
    }

    pub async fn download_review(&self) -> Result<crate::LibraryDownloadReview, LibraryError> {
        executor::with_io_context(async {
            let _files = self.storage().await?;
            let library = &self.owner.resources;
            library.download_review().await
        })
        .await
    }

    pub async fn download_all_books(&self, confirmed_books: Vec<BookId>) -> Result<(), LibraryError> {
        executor::with_io_context(async {
            let _activity = self.owner.resources.events.start_activity(Some(LibraryBusyReason::DownloadingBooks));
            let _files = self.storage().await?;
            let library = &self.owner.resources;
            library.download_books_locally(&confirmed_books).await
        })
        .await
    }

    pub async fn local_storage_usage(&self) -> Result<Option<u64>, LibraryError> {
        self.database().query(move |database| database.local_book_storage_bytes()).await
    }
}

impl LibraryResources {
    pub(crate) fn request_downloads(&self, hashes: &[BookId]) -> Result<(), LibraryError> {
        if hashes.is_empty() {
            return Ok(());
        }
        if cfg!(target_arch = "wasm32") {
            return Err(LibraryError::from("this library streams books in the browser"));
        }

        self.events.request_downloads(hashes);
        self.requests.downloads.notify_one();
        Ok(())
    }

    pub(crate) fn check_book_eviction(&self) -> Result<(), LibraryError> {
        if !self.asset_storage_enabled() {
            return Err(LibraryError::from("cloud book storage is off; keep the local downloads"));
        }
        Ok(())
    }

    /// Evicts downloaded book files without deleting the library book,
    /// its placements, reading state, or relationships.
    pub(crate) async fn remove_local_book_copy(&self, storage: &AssetStore, book_id: BookId) -> Result<DownloadState, LibraryError> {
        if self.evict_local_book(book_id).await? {
            Ok(DownloadState::NotDownloaded)
        } else {
            persistent_download_state(&self.database, storage, book_id).await
        }
    }

    /// Shared policy, completion, and notifications for single and bulk removal.
    pub(crate) async fn evict_local_book(&self, book_id: BookId) -> Result<bool, LibraryError> {
        let enabled = self.asset_storage_enabled.clone();
        let evicted = self
            .database
            .run(move |database| {
                if !enabled.load(Ordering::Acquire) {
                    return Err(LibraryError::from("cloud book storage is off; keep the local downloads"));
                }
                database.evict_local_book(&book_id)
            })
            .await?;
        if evicted {
            self.finish_file_changes(FileScope::Books(vec![book_id], Vec::new())).await?;
        }
        Ok(evicted)
    }
}

pub(super) async fn persistent_download_state(db: &LibraryDatabase, assets: &AssetStore, book_id: BookId) -> Result<DownloadState, LibraryError> {
    let available = crate::transfers::books::local_book_available(db, assets, book_id).await?;
    Ok(if available { DownloadState::Downloaded } else { DownloadState::NotDownloaded })
}

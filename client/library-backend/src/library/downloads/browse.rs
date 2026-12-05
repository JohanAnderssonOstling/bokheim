//! Browse-driven downloads and eviction over shared database queries.

use super::persistent_download_state;
use crate::library::LibraryResources;
use crate::{LibraryError, BookId};
use library_files::AssetStore;
use library_model::{DownloadState, LibraryBrowseQuery};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LibraryDownloadReview {
    pub download_book_ids: Vec<BookId>,
    pub download_bytes: Option<u64>,
}

impl LibraryResources {
    pub(crate) async fn download_review(&self) -> Result<LibraryDownloadReview, LibraryError> {
        let assets = self.storage.clone();
        let books = self.database.run(move |database| database.cloud_quota_books()).await?;
        let mut storage = LibraryDownloadReview { download_bytes: Some(0), ..Default::default() };
        for book in books {
            if !book.server_has_book {
                continue;
            }
            if persistent_download_state(&self.database, &assets, book.book_id).await? != DownloadState::Downloaded {
                storage.download_book_ids.push(book.book_id);
                storage.download_bytes = storage.download_bytes.and_then(|bytes| (book.size_bytes > 0).then_some(book.size_bytes).and_then(|size| bytes.checked_add(size)));
            }
        }
        Ok(storage)
    }

    pub(crate) async fn queue_browse_downloads(&self, query: LibraryBrowseQuery) -> Result<(), LibraryError> {
        self.request_downloads(&self.database.run(move |database| database.browse_book_ids(&query, false)).await?)
    }

    /// Remove local copies within the same filtered scope used for downloads.
    pub(crate) async fn evict_browse_downloads(&self, storage: &AssetStore, query: LibraryBrowseQuery) -> Result<usize, LibraryError> {
        self.check_book_eviction()?;
        let hashes = self.database.run(move |database| database.browse_book_ids(&query, true)).await?;
        let mut evicted = 0;
        for book_id in hashes {
            if !self.evict_local_book(storage, book_id).await? {
                continue;
            }
            evicted += 1;
            tokio::task::yield_now().await;
        }
        Ok(evicted)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

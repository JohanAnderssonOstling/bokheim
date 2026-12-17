//! Verified library transfers and explicitly saved book copies.

#[cfg(not(target_arch = "wasm32"))]
use crate::asset_store::AssetStore;
#[cfg(not(target_arch = "wasm32"))]
use crate::executor;
use crate::library::downloads::persistent_download_state;
#[cfg(not(target_arch = "wasm32"))]
use crate::library::LibraryHandle;
use crate::library::LibraryResources;
use crate::LibraryError;
#[cfg(not(target_arch = "wasm32"))]
use book_access::BoxedBookReader;
#[cfg(target_arch = "wasm32")]
use client_platform_runtime::executor::storage_call;
use content_address::BookId;
#[cfg(not(target_arch = "wasm32"))]
use library_database::transfer::{BookTransferState, ImportedBook, LocalBookMetadata};
#[cfg(not(target_arch = "wasm32"))]
use library_model::DirId;
use library_model::DownloadState;
use remote_book_access::{describe_remote_file, RemoteBookAccess};
use std::collections::HashSet;
#[cfg(target_arch = "wasm32")]
use std::io;

#[cfg(not(target_arch = "wasm32"))]
pub struct TransferResource {
    length: u64,
    pub reader: BoxedBookReader,
    pub state: BookTransferState,
}

impl LibraryResources {
    /// Save missing books and confirm their local presence before returning.
    pub(crate) async fn download_books_locally(&self, books: &[BookId]) -> Result<(), LibraryError> {
        let database = &self.database;
        let assets = self.storage.clone();
        let mut seen = HashSet::new();
        for &hash in books {
            if !seen.insert(hash) || persistent_download_state(database, &assets, hash).await? == DownloadState::Downloaded {
                continue;
            }
            self.account.while_authorized(Box::pin(self.save_book_locally(hash))).await??;
        }
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) async fn save_browser_book_locally(&self, hash: BookId) -> Result<(), LibraryError> {
        let assets = self.storage.clone();
        let (expected, content, paths) = self.database.query(move |database| Ok((database.transfer_byte_checksum(hash)?, database.book_content(hash)?, database.book_paths(&hash)?))).await?;
        let local = assets.verified_book_reader(paths, content.for_transfer(expected)).await?;
        let staged = if let Some(book) = local {
            let storage = assets.clone();
            // Retain the reader until the storage copy finishes,
            // including when the library operation is cancelled.
            storage_call(move || async move { storage.copy_verified_book(&book).await }).await??
        } else {
            let (file, _) = describe_remote_file(&self.http_client, &self.account, self.id, hash).await?;
            let length = file.length;
            let access = RemoteBookAccess::new(self.http_client.clone(), self.account.clone(), self.id, file);
            assets.stage_transfer_chunks(length, expected, async move |offset, count| access.read(offset, count).await.map_err(io::Error::other)).await?
        };
        let size_bytes = staged.size_bytes();
        let checksum = staged.byte_checksum();
        self.database.publish_book(staged, move |database, publication| database.complete_stored_book_download(hash, checksum, size_bytes, publication?)).await?;
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn export_transfer_book(&self, storage: &AssetStore, hash: BookId) -> Result<TransferResource, LibraryError> {
        let LocalBookMetadata { mut state, paths, content } = self.database.run(move |database| database.local_book_metadata(hash)).await?;
        let (reader, length) = if let Some(book) = storage.verified_book_reader(paths, content.for_transfer(state.byte_checksum)).await? {
            state.byte_checksum = Some(book.byte_checksum);
            let length = book.length;
            (Box::new(book) as BoxedBookReader, length)
        } else {
            // Read the original asset, including an MP3 folder's archive.
            let (file, prefix) = describe_remote_file(&self.http_client, &self.account, self.id, hash).await?;
            let length = file.length;
            let access = RemoteBookAccess::new(self.http_client.clone(), self.account.clone(), self.id, file);
            (book_access::remote_file::native_reader(length, prefix, access.fetch())?, length)
        };
        Ok(TransferResource { reader, state, length })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl LibraryHandle {
    pub(crate) async fn export_transfer_book(&self, book_id: BookId) -> Result<TransferResource, LibraryError> {
        executor::with_io_context(async {
            let session = &self.owner.resources;
            let storage = self.storage().await?;
            session.export_transfer_book(&storage, book_id).await
        })
        .await
    }

    pub(crate) async fn import_transfer_book(&self, parent_id: DirId, file_name: String, resource: TransferResource) -> Result<ImportedBook, LibraryError> {
        self.run_import(move |session| async move { Box::pin(session.import_transferred_book(parent_id, file_name, resource.reader, resource.length, resource.state)).await }).await
    }
}

//! Account reads independent of the storage publication lock.

use crate::library::{DirectPlayback, LibraryHandle, RemoteFile};
use crate::{LibraryError, BookId};
use book_access::remote_file::range_byte_count;
use futures_util::FutureExt;
use remote_book_access::RemoteBookAccess;
use std::{future::Future, panic::AssertUnwindSafe};

impl LibraryHandle {
    /// Run reads in the shared I/O context and convert panics to read errors.
    pub(super) async fn run_read<T>(&self, read: impl Future<Output = Result<T, LibraryError>>) -> Result<T, LibraryError> {
        self.run_io(async { AssertUnwindSafe(read).catch_unwind().await.unwrap_or_else(|_| Err(LibraryError::from("library read panicked"))) }).await
    }

    pub async fn read_file_range(&self, source: RemoteFile, offset: u64, length: usize) -> Result<Vec<u8>, LibraryError> {
        self.run_read(async {
            let context = &self.owner.resources;
            RemoteBookAccess::new(context.http_client.clone(), context.account.clone(), context.id, source).read(offset, length).await.map_err(LibraryError::from)
        })
        .await
    }

    pub async fn read_file_ranges(&self, source: RemoteFile, ranges: Vec<(u64, usize)>) -> Result<Vec<u8>, LibraryError> {
        range_byte_count(&ranges, source.length, 4 * 1024 * 1024).ok_or_else(|| LibraryError::from("invalid book ranges"))?;
        self.run_read(async {
            let context = &self.owner.resources;
            RemoteBookAccess::new(context.http_client.clone(), context.account.clone(), context.id, source).read_ranges(ranges).await.map_err(LibraryError::from)
        })
        .await
    }

    /// Renewal authorizes the same remote book without reopening local metadata.
    pub async fn renew_remote_audio(&self, book_id: BookId) -> Result<DirectPlayback, LibraryError> {
        self.run_read(async {
            let context = &self.owner.resources;
            remote_book_access::direct_audio_source(&context.http_client, &context.account, context.id, book_id).await.map_err(LibraryError::from)
        })
        .await
    }
}

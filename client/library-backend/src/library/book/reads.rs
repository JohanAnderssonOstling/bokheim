//! Account reads independent of the storage publication lock.

use crate::library::{DirectPlayback, LibraryHandle, RemoteFile};
use crate::{BookId, LibraryError, executor};
use book_access::remote_file::range_byte_count;
use futures_util::FutureExt;
use remote_book_access::RemoteBookAccess;
use std::{future::Future, panic::AssertUnwindSafe};

/// Run reads in the shared I/O context and convert panics to read errors.
pub(super) fn run_read<T>(read: impl Future<Output = Result<T, LibraryError>>) -> impl Future<Output = Result<T, LibraryError>> {
    executor::with_io_context(AssertUnwindSafe(read).catch_unwind().map(|result| result.unwrap_or_else(|_| Err(LibraryError::from("library read panicked")))))
}

impl LibraryHandle {
    pub fn read_file_range(&self, source: RemoteFile, offset: u64, length: usize) -> impl Future<Output = Result<Vec<u8>, LibraryError>> + '_ {
        run_read(async move {
            let context = &self.owner.resources;
            RemoteBookAccess::new(context.http_client.clone(), context.account.clone(), context.id, source).read(offset, length).await.map_err(LibraryError::from)
        })
    }

    pub async fn read_file_ranges(&self, source: RemoteFile, ranges: Vec<(u64, usize)>) -> Result<Vec<u8>, LibraryError> {
        range_byte_count(&ranges, source.length, 4 * 1024 * 1024).ok_or_else(|| LibraryError::from("invalid book ranges"))?;
        run_read(async move {
            let context = &self.owner.resources;
            RemoteBookAccess::new(context.http_client.clone(), context.account.clone(), context.id, source).read_ranges(ranges).await.map_err(LibraryError::from)
        })
        .await
    }

    /// Renewal authorizes the same remote book without reopening local metadata.
    pub fn renew_remote_audio(&self, book_id: BookId) -> impl Future<Output = Result<DirectPlayback, LibraryError>> + '_ {
        run_read(async move {
            let context = &self.owner.resources;
            remote_book_access::direct_audio_source(&context.http_client, &context.account, context.id, book_id).await.map_err(LibraryError::from)
        })
    }
}

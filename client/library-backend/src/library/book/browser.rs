//! Local browser cursors and media URLs have one library owner.
use super::reads::run_read;
use crate::LibraryError;
use crate::library::LibraryHandle;
use client_platform_web::{range_reader::ReaderLease, transport::resources::LocalMediaLease};
use futures_util::TryFutureExt;
use operation_failure::OperationError;
use std::{collections::HashMap, future::Future, sync::Arc};
use uuid::Uuid;

pub(crate) enum BookResource {
    Local(ReaderLease),
    Audiobook(LocalMediaLease),
}

pub(crate) type BookResources = HashMap<Uuid, BookResource>;

/// Shared only when a fetcher and its in-flight reads retain the same resource.
pub(crate) struct BookSubscription {
    handle: LibraryHandle,
    id: Uuid,
}

impl LibraryHandle {
    pub(super) fn retain_book(&self, resource: BookResource) -> Result<BookSubscription, LibraryError> {
        let mut books = self.owner.resources.books.lock().expect("library book resources");
        if self.is_closed() {
            return Err(LibraryError::from("library is no longer running"));
        }
        let id = Uuid::new_v4();
        books.insert(id, resource);
        Ok(BookSubscription { handle: self.clone(), id })
    }
}

impl BookSubscription {
    pub(super) fn read(self: Arc<Self>, offset: u64, length: usize) -> impl Future<Output = Result<Vec<u8>, OperationError>> + Send + 'static {
        run_read(async move {
            crate::executor::run_blocking(move || {
                let mut books = self.handle.owner.resources.books.lock().expect("library book resources");
                let Some(BookResource::Local(reader)) = books.get_mut(&self.id) else { return Err("book source closed; reopen the book".into()) };
                reader.read_range(offset, length)
            })
            .await?
            .map_err(LibraryError::from)
        })
        .map_err(|error| OperationError::from_classified(&error))
    }
}

impl Drop for BookSubscription {
    fn drop(&mut self) {
        drop(self.handle.owner.resources.books.lock().expect("library book resources").remove(&self.id));
    }
}

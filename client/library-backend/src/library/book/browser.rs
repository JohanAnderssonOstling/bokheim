//! Local browser resources have one library owner and explicit reader leases.
use crate::LibraryError;
use crate::library::LibraryHandle;
use client_platform_web::{range_reader::ReaderLease, transport::resources::LocalMediaLease};
use operation_failure::OperationError;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub(crate) enum BookLease {
    Local(ReaderLease),
    Audiobook(LocalMediaLease),
}

pub(crate) type BookResources = HashMap<Uuid, BookLease>;

/// Shared only when a fetcher and its in-flight reads retain the same resource.
pub(crate) struct BookSubscription {
    handle: LibraryHandle,
    id: Uuid,
}

impl LibraryHandle {
    pub(super) fn retain_book(&self, lease: BookLease) -> Result<BookSubscription, LibraryError> {
        let mut books = self.owner.resources.books.lock().expect("library book leases");
        if self.is_closed() {
            return Err(LibraryError::from("library is no longer running"));
        }
        let id = Uuid::new_v4();
        books.insert(id, lease);
        Ok(BookSubscription { handle: self.clone(), id })
    }
}

impl BookSubscription {
    pub(super) async fn read(self: Arc<Self>, offset: u64, length: usize) -> Result<Vec<u8>, OperationError> {
        let library = self.handle.clone();
        library
            .run_read(async move {
                crate::executor::run_blocking(move || {
                    let mut books = self.handle.owner.resources.books.lock().expect("library book leases");
                    let Some(BookLease::Local(reader)) = books.get_mut(&self.id) else { return Err("book source closed; reopen the book".into()) };
                    reader.read_range(offset, length)
                })
                .await?
                .map_err(LibraryError::from)
            })
            .await
            .map_err(|error| OperationError::from_classified(&error))
    }
}

impl Drop for BookSubscription {
    fn drop(&mut self) {
        drop(self.handle.owner.resources.books.lock().expect("library book leases").remove(&self.id));
    }
}

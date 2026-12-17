//! Library batches own book preparation, network passes, and scan loops.
use super::requests::SyncBatch;
use super::LibraryResources;
use crate::placement::FileScope;
use crate::LibraryError;
use client_platform_runtime::executor::{available_parallelism, run_blocking};
use client_platform_runtime::task_scope::until_cancelled;
use content_address::BookId;
use futures_util::future::join_all;
use futures_util::FutureExt;
use operation_failure::{Classified, Failure};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl LibraryResources {
    async fn prepare_books(&self, books: Vec<BookId>, refresh: bool) -> Result<(), LibraryError> {
        let (thumbnails, indexes) = self
            .database
            .query(move |database| {
                let indexes = database.prepare_text_index((!refresh).then_some(books.as_slice()))?;
                let thumbnails = if refresh { database.pending_thumbnail_preparation()? } else { books };
                Ok((thumbnails, indexes))
            })
            .await?;
        self.requests.request_thumbnails(thumbnails);
        for book in indexes {
            self.report(super::browse::text_search::index_book(&self.database, &self.storage, &*self.cpu, book).await);
        }
        Ok(())
    }

    pub(crate) fn request_book_preparation(&self, books: impl IntoIterator<Item = BookId>) {
        let books = books.into_iter().collect::<Vec<_>>();
        if self.events.is_closed() || books.is_empty() {
            return;
        }
        self.requests.request_thumbnails(books.iter().copied());
        self.requests.request(SyncBatch::books(books));
    }

    /// One thumbnail worker per available core takes books from the queue. Work
    /// left pending by an earlier run starts at launch instead of after the first sync.
    async fn thumbnail_requests(&self) {
        let pending = async {
            let books = self.database.query(|database| database.pending_thumbnail_preparation()).await?;
            self.requests.request_thumbnails(books);
            Ok::<_, LibraryError>(())
        };
        self.report(pending.await);
        let workers = (0..available_parallelism()).map(|_| async {
            while let Ok(book) = self.requests.thumbnails.recv().await {
                #[cfg(not(target_arch = "wasm32"))]
                let _files = self.file_access.read().await;
                let job = AssertUnwindSafe(self.run_thumbnail_job(book)).catch_unwind().await;
                self.report(job.unwrap_or_else(|_| Err(LibraryError::from("thumbnail preparation panicked"))));
            }
        });
        join_all(workers).await;
    }

    async fn refresh_taxonomy_assignments(&self) -> Result<(), LibraryError> {
        let Some(mut snapshot) = self.database.query(|database| database.taxonomy_refresh_snapshot()).await? else { return Ok(()) };
        loop {
            let (next, more) = self
                .database
                .query(move |database| {
                    let more = snapshot.read_page(database)?;
                    Ok((snapshot, more))
                })
                .await?;
            snapshot = next;
            if !more {
                break;
            }
        }
        let mut apply = run_blocking(move || snapshot.prepare_batches()).await??;
        loop {
            let (next, more) = self
                .database
                .run(move |database| {
                    let more = apply(database)?;
                    Ok((apply, more))
                })
                .await?;
            apply = next;
            if !more {
                return Ok(());
            }
        }
    }

    pub(super) async fn initialize(&self) {
        if let Err(error) = self.refresh_taxonomy_assignments().await {
            log::warn!("taxonomy refresh will resume next launch: {error}");
        } else {
            self.events.contents_changed();
        }
    }

    pub(super) async fn background(self: Arc<Self>) {
        let operations = async {
            let initialize = async {
                #[cfg(not(target_arch = "wasm32"))]
                let _files = self.file_access.read().await;
                #[cfg(all(feature = "scanner", not(target_arch = "wasm32")))]
                self.requests.scan();
                if AssertUnwindSafe(self.initialize()).catch_unwind().await.is_err() {
                    log::error!("library {} initialization panicked", self.id);
                }
                self.requests.request(SyncBatch { refresh: true, ..SyncBatch::books([]) });
            };
            let account_changes = async {
                let mut account = self.account.subscribe_status();
                while account.changed().await.is_ok() {
                    self.events.publish(library_model::LibraryUpdate::SyncStatusChanged);
                }
            };
            // Keep the long-lived loops on the heap: embedding all their state
            // in this task overflows Android's UI stack when spawning it.
            #[cfg(all(feature = "scanner", not(target_arch = "wasm32")))]
            tokio::join!(initialize, self.sync_batches().boxed(), self.transfer_requests().boxed(), self.download_requests().boxed(), self.thumbnail_requests().boxed(), self.scan_changes().boxed(), account_changes);
            #[cfg(all(not(feature = "scanner"), not(target_arch = "wasm32")))]
            tokio::join!(initialize, self.sync_batches().boxed(), self.transfer_requests().boxed(), self.download_requests().boxed(), self.thumbnail_requests().boxed(), account_changes);
            #[cfg(target_arch = "wasm32")]
            tokio::join!(initialize, self.sync_batches().boxed_local(), self.transfer_requests().boxed_local(), self.thumbnail_requests().boxed_local(), account_changes);
        };
        until_cancelled(operations, self.events.closed()).await;
    }

    async fn sync_batches(&self) {
        loop {
            self.requests.sync.notified().await;
            while let Some(batch) = self.requests.take_sync() {
                let result = AssertUnwindSafe(self.sync_batch(batch)).catch_unwind().await.unwrap_or_else(|_| Err(LibraryError::from("library sync panicked")));
                self.report(result);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn download_requests(&self) {
        loop {
            self.requests.downloads.notified().await;
            while !self.events.queued_downloads().is_empty() {
                let _files = self.file_access.read().await;
                let Ok(result) = AssertUnwindSafe(self.remote_operation(self.download_requested_books())).catch_unwind().await else {
                    log::error!("library {} download panicked", self.id);
                    break;
                };
                let blocked = result.as_ref().err().is_some_and(|error| matches!(error.failure(), Some(Failure::SignInRequired | Failure::AccountChanged)));
                self.report(result);
                if blocked {
                    break;
                }
            }
        }
    }

    async fn sync_batch(&self, batch: SyncBatch) -> Result<(), LibraryError> {
        let Some(mut books) = batch.books else {
            return self.remote_operation(async { self.drain_outbox().await.map_err(LibraryError::from) }).await;
        };
        #[cfg(not(target_arch = "wasm32"))]
        let _files = self.file_access.read().await;
        self.report(self.remote_operation(async { if batch.refresh { self.synchronize().await } else { self.drain_outbox().await }.map_err(LibraryError::from) }).await);
        // A completed command only needs its asset passes. Imports may still
        // need other placements of their books; failures and refresh recover all.
        if batch.refresh || batch.recover || !books.is_empty() || !batch.directories.is_empty() {
            let (completed, files) =
                crate::placement::finish_file_changes(&self.storage, &self.database, if batch.refresh || batch.recover { FileScope::All } else { FileScope::Books(books.iter().copied().collect(), batch.directories.into_iter().collect()) })
                    .await;
            self.report(files);
            books.extend(completed);
        }
        self.report(self.prepare_books(books.iter().copied().collect(), batch.refresh).await);
        // Local changes and public metadata also complete while signed out.
        let scope = (!batch.refresh).then(|| books.into_iter().collect::<Vec<_>>());
        if scope.as_ref().is_none_or(|books| !books.is_empty()) {
            self.report(self.enrich(scope.clone()).await);
        }
        self.requests.request_transfers(scope);
        // Publish enrichment before finishing this batch.
        self.remote_operation(async { self.drain_outbox().await.map_err(LibraryError::from) }).await
    }

    /// Uploads take as long as the files are large. Record sync keeps
    /// running meanwhile, and each upload confirmation requests a publish.
    async fn transfer_requests(&self) {
        loop {
            self.requests.transfers.notified().await;
            while let Some(scope) = self.requests.take_transfers() {
                #[cfg(not(target_arch = "wasm32"))]
                let _files = self.file_access.read().await;
                let transfers = self.remote_operation(async {
                    // Failure in either direction must not cancel the other transfer pass.
                    let (upload, download) = futures_util::join!(self.run_upload_pass(), self.run_download_pass(scope.as_deref()));
                    let blocked = upload.as_ref().err().and_then(|error| error.failure()) == Some(Failure::CloudStorageFull);
                    if self.upload_quota_blocked.swap(blocked, Ordering::AcqRel) != blocked {
                        self.events.publish(library_model::LibraryUpdate::SyncStatusChanged);
                    }
                    self.report(upload);
                    self.report(download);
                    Ok(())
                });
                let result = AssertUnwindSafe(transfers).catch_unwind().await.unwrap_or_else(|_| Err(LibraryError::from("book transfer panicked")));
                self.report(result);
            }
        }
    }

    /// Keep live account checks and cancellation around each registered remote phase.
    fn remote_operation<T, F: Future<Output = Result<T, LibraryError>>>(&self, operation: F) -> impl Future<Output = Result<T, LibraryError>> + use<'_, T, F> {
        self.account
            .while_authorized(async move {
                if !self.remote_ready().await? {
                    return Err(LibraryError::from(operation_failure::OperationError::classified(Failure::SignInRequired, "waiting for library registration")));
                }
                operation.await
            })
            .map(|result| result?)
    }

    pub(crate) fn report<T>(&self, result: Result<T, LibraryError>) -> bool {
        if let Err(error) = result {
            if matches!(error.failure(), Some(Failure::SignInRequired | Failure::AccountChanged)) {
                log::debug!("library {} is waiting for its account: {error}", self.id);
            } else {
                log::warn!("library {} will resume with the next batch: {error}", self.id);
            }
            true
        } else {
            false
        }
    }

    #[cfg(all(feature = "scanner", not(target_arch = "wasm32")))]
    async fn scan_changes(&self) {
        use crate::executor::sleep;
        use std::time::Duration;
        let mut changes = self.requests.scan_changes();
        loop {
            if changes.wait_for(|requested| *requested).await.is_err() {
                return;
            }
            let result = AssertUnwindSafe(async {
                let mut delay = Duration::from_millis(500);
                loop {
                    let wait = tokio::select! {
                        result = sleep(delay) => result,
                        _ = changes.changed(), if delay > Duration::from_millis(500) => sleep(Duration::from_millis(500)).await,
                    };
                    if self.report(wait) {
                        break;
                    }
                    self.requests.scan_started();
                    changes.borrow_and_update();
                    let retry = {
                        let _files = self.file_access.read().await;
                        #[cfg(feature = "watcher")]
                        let missing_watcher = {
                            let mut watcher = self.watcher.lock().expect("library folder watcher");
                            if watcher.as_ref().is_none_or(|watcher| !watcher.is_active()) {
                                *watcher = super::import::watcher::watch(self.storage.native_library_root(), self.requests.clone()).map_err(|error| log::warn!("could not watch library folder: {error}")).ok();
                            }
                            watcher.is_none()
                        };
                        #[cfg(not(feature = "watcher"))]
                        let missing_watcher = false;
                        // Changes request the next scan; only a folder without a
                        // watcher is polled.
                        match self.scan_folder().await {
                            Ok(()) => missing_watcher.then_some(Duration::from_secs(30)),
                            Err(error) => {
                                self.report::<()>(Err(error));
                                None
                            }
                        }
                    };
                    if self.requests.scan_requested() {
                        delay = Duration::from_millis(500);
                    } else if let Some(retry) = retry {
                        delay = retry;
                    } else {
                        break;
                    }
                }
            })
            .catch_unwind()
            .await;
            if result.is_err() {
                log::error!("library {} scan panicked", self.id);
            }
        }
    }
}

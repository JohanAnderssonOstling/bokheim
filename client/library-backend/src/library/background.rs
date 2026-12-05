//! Library batches own book preparation, network passes, and scan loops.
use super::LibraryResources;
use super::requests::SyncBatch;
use crate::LibraryError;
use crate::replication::{PullPolicy, SyncError, SyncResult};
use client_platform_runtime::task_scope::until_cancelled;
use content_address::BookId;
use futures_util::FutureExt;
use operation_failure::{Classified, Failure};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl LibraryResources {
    pub(crate) fn request_sync(&self, refresh: bool, books: impl IntoIterator<Item = BookId>) {
        self.requests.request_sync(refresh, books, false);
    }

    async fn prepare_books(&self, books: Vec<BookId>, refresh: bool) -> Result<(), LibraryError> {
        let (thumbnails, indexes) = self
            .database
            .run(move |database| {
                let indexes = database.prepare_text_index((!refresh).then_some(books.as_slice()))?;
                let thumbnails = if refresh { database.pending_thumbnail_preparation()? } else { books };
                Ok((thumbnails, indexes))
            })
            .await?;
        for book in thumbnails {
            self.report(self.run_thumbnail_job(book).await);
        }
        for book in indexes {
            self.report(super::browse::text_search::index_book(&self.database, &self.storage, &*self.cpu, book).await);
        }
        Ok(())
    }

    pub(crate) fn request_book_preparation(&self, books: impl IntoIterator<Item = BookId>) {
        let mut books = books.into_iter().peekable();
        if self.events.is_closed() || books.peek().is_none() {
            return;
        }
        self.request_sync(false, books);
    }

    pub(super) async fn initialize(&self) {
        if let Err(error) = self.database.run(|database| database.refresh_taxonomy_assignments()).await {
            log::warn!("taxonomy refresh will resume next launch: {error}");
        } else {
            self.events.contents_changed();
        }
    }

    pub(super) async fn background(self: Arc<Self>) {
        let initialize = async {
            #[cfg(not(target_arch = "wasm32"))]
            let _files = self.file_access.read().await;
            #[cfg(all(feature = "scanner", not(target_arch = "wasm32")))]
            self.requests.scan();
            if AssertUnwindSafe(self.initialize()).catch_unwind().await.is_err() {
                log::error!("library {} initialization panicked", self.id);
            }
            self.request_sync(true, []);
        };
        let operations = async {
            #[cfg(all(feature = "scanner", not(target_arch = "wasm32")))]
            tokio::join!(initialize, self.sync_batches(), self.download_requests(), self.scan_changes());
            #[cfg(all(not(feature = "scanner"), not(target_arch = "wasm32")))]
            tokio::join!(initialize, self.sync_batches(), self.download_requests());
            #[cfg(target_arch = "wasm32")]
            tokio::join!(initialize, self.sync_batches());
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

    /// The caller completes committed incoming pages even if a later request
    /// fails. Replication itself never executes filesystem work.
    pub(crate) async fn synchronize(&self) -> SyncResult<()> {
        let books = self.synchronize_books().await?;
        self.request_book_preparation(books);
        Ok(())
    }

    async fn synchronize_books(&self) -> SyncResult<Vec<BookId>> {
        let _exchange = self.exchange.lock().await;
        let result = self.exchange_sync(PullPolicy::Apply).await;
        let books = result.as_ref().map(|outcome| outcome.books.iter().copied().collect()).unwrap_or_default();
        let directories = result.as_ref().map(|outcome| outcome.directories.iter().copied().collect::<Vec<_>>()).unwrap_or_default();
        let (mut completed, files) = crate::placement::finish_file_changes(&self.storage, &self.database, &self.events, books, &directories, true).await;
        if let Err(error) = &files {
            log::warn!("incoming file changes will resume in the next sync: {error}");
        }
        if result.is_err() || files.is_err() {
            self.request_book_preparation(completed.iter().copied());
        }
        let outcome = result?;
        files.map_err(SyncError::failed)?;
        completed.extend(outcome.books);
        completed.sort_unstable();
        completed.dedup();
        if let Some(cursor) = outcome.pull_cursor {
            let completed_at = u64::try_from(web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH)?.as_millis())?;
            self.database.run(move |database| database.sync_complete_pull(&cursor, completed_at)).await?;
            self.events.publish(library_model::LibraryUpdate::SyncStatusChanged);
        }
        Ok(completed)
    }

    async fn sync_batch(&self, mut batch: SyncBatch) -> Result<(), LibraryError> {
        if !batch.work {
            return self.remote_operation(async { self.drain_outbox().await.map_err(LibraryError::from) }).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _files = self.file_access.read().await;
        // A completed command only needs its asset passes. Imports may still
        // need other placements of their books; failures and refresh recover all.
        if batch.refresh || batch.recover || !batch.books.is_empty() {
            let (completed, files) = crate::placement::finish_file_changes(&self.storage, &self.database, &self.events, batch.books.iter().copied().collect(), &[], batch.refresh || batch.recover).await;
            self.report(files);
            batch.books.extend(completed);
        }
        self.report(self.prepare_books(batch.books.iter().copied().collect(), batch.refresh).await);
        let sync = self
            .remote_operation(async {
                let result = if batch.refresh { self.synchronize_books().await } else { self.drain_outbox().await.map(|()| Vec::new()) };
                result.map_err(LibraryError::from)
            })
            .await;
        match sync {
            Ok(books) => {
                if !books.is_empty() {
                    self.report(self.prepare_books(books.clone(), false).await);
                    batch.books.extend(books);
                }
            }
            Err(error) => {
                self.report::<()>(Err(error));
            }
        }
        // Local changes and public metadata also complete while signed out.
        let scope = (!batch.refresh).then(|| batch.books.into_iter().collect::<Vec<_>>());
        if scope.as_ref().is_none_or(|books| !books.is_empty()) {
            self.report(self.enrich(scope.clone()).await.map_err(LibraryError::from));
        }
        self.remote_operation(async {
            // Failure in either direction must not cancel the other transfer pass.
            let (upload, download) = futures_util::join!(self.run_upload_pass(), self.run_download_pass(scope.as_deref()));
            let blocked = upload.as_ref().err().and_then(|error| error.failure()) == Some(Failure::CloudStorageFull);
            if self.upload_quota_blocked.swap(blocked, Ordering::AcqRel) != blocked {
                self.events.publish(library_model::LibraryUpdate::SyncStatusChanged);
            }
            self.report(upload);
            self.report(download);
            // Publish enrichment and upload completions before finishing this batch.
            self.report(self.drain_outbox().await.map_err(LibraryError::from));
            Ok(())
        })
        .await
    }

    /// Keep live account checks and cancellation around each registered remote phase.
    async fn remote_operation<T>(&self, operation: impl Future<Output = Result<T, LibraryError>>) -> Result<T, LibraryError> {
        self.account
            .while_authorized(async {
                if !self.remote_ready().await? {
                    return Err(LibraryError::from(operation_failure::OperationError::classified(Failure::SignInRequired, "waiting for library registration")));
                }
                operation.await
            })
            .await?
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
        use super::import::filesystem_scan::FolderScan;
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
                    if self.report(wait.map_err(LibraryError::from)) {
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
                        match self.scan_folder().await {
                            Ok(FolderScan::Complete) => missing_watcher.then_some(Duration::from_secs(30)),
                            Ok(FolderScan::ChangedDuringScan) => Some(Duration::from_secs(1)),
                            Ok(FolderScan::Deferred | FolderScan::Incomplete) => Some(Duration::from_secs(30)),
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

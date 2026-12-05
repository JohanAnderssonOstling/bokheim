//! Per-library wakeups coalesce work; SQLite owns durable pending operations.
use content_address::BookId;
use std::collections::HashSet;
use std::sync::Mutex;
use tokio::sync::{Notify, watch};

#[derive(Default)]
pub(super) struct SyncBatch {
    pub refresh: bool,
    pub work: bool,
    /// Failed foreground work may include directories outside the book scope.
    pub recover: bool,
    pub books: HashSet<BookId>,
}

pub(crate) struct LibraryRequests {
    batch: Mutex<Option<SyncBatch>>,
    pub sync: Notify,
    pub downloads: Notify,
    scan: watch::Sender<bool>,
}

impl LibraryRequests {
    pub fn new() -> Self {
        Self { batch: Mutex::default(), sync: Notify::new(), downloads: Notify::new(), scan: watch::channel(false).0 }
    }

    pub fn request_sync(&self, refresh: bool, books: impl IntoIterator<Item = BookId>, recover: bool) {
        let mut batch = self.batch.lock().expect("pending synchronization");
        let batch = batch.get_or_insert_with(SyncBatch::default);
        batch.refresh |= refresh;
        batch.work = true;
        batch.recover |= recover;
        batch.books.extend(books);
        self.sync.notify_one();
        self.downloads.notify_one();
    }

    /// Publishing registers does not require file, cover, or download work.
    pub fn request_publication(&self) {
        self.batch.lock().expect("pending synchronization").get_or_insert_with(SyncBatch::default);
        self.sync.notify_one();
    }

    pub(super) fn take_sync(&self) -> Option<SyncBatch> {
        self.batch.lock().expect("pending synchronization").take()
    }

    pub fn scan(&self) {
        self.scan.send_replace(true);
    }

    pub fn scan_started(&self) {
        self.scan.send_replace(false);
    }

    pub fn scan_requested(&self) -> bool {
        *self.scan.borrow()
    }

    pub fn scan_changes(&self) -> watch::Receiver<bool> {
        self.scan.subscribe()
    }
}

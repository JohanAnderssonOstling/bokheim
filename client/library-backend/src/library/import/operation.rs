//! Progress and completion of an accepted import, independent of its observer.

use crate::{BookId, ImportFailure, LibraryError};
use library_model::ImportProgress;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Debug, Default)]
pub struct ImportReport {
    pub books: Vec<BookId>,
    pub imported: usize,
    pub already_present: usize,
    pub failures: Vec<ImportFailure>,
    pub warnings: Vec<String>,
    pub skipped_pdf_annotations: usize,
}

impl ImportReport {
    pub(super) fn failed(error: LibraryError) -> Self {
        Self { failures: vec![ImportFailure::file(&[], &error)], ..Default::default() }
    }
}

#[derive(Clone, Debug)]
pub enum ImportState {
    Progress(ImportProgress),
    Finished(Arc<ImportReport>),
}

#[derive(Clone)]
pub struct ImportOperation {
    pub id: Uuid,
    pub name: String,
    updates: watch::Receiver<ImportState>,
}

impl ImportOperation {
    pub fn failed(name: String, error: LibraryError) -> Self {
        let (operation, reporter) = Self::new(name);
        reporter.finish(ImportReport::failed(error));
        operation
    }

    pub(crate) fn new(name: String) -> (Self, ImportReporter) {
        let (state, mut updates) = watch::channel(ImportState::Progress(ImportProgress::Queued { ahead: 0 }));
        updates.mark_changed();
        (Self { id: Uuid::new_v4(), name, updates }, ImportReporter { state })
    }

    /// The initial state and terminal report are observable even when work is fast.
    pub async fn next(&mut self) -> ImportState {
        if !matches!(*self.updates.borrow(), ImportState::Finished(_)) && self.updates.changed().await.is_err() {
            return ImportState::Finished(Arc::new(ImportReport::failed("Import stopped before completing".into())));
        }
        self.updates.borrow_and_update().clone()
    }

    pub async fn result(mut self) -> Arc<ImportReport> {
        loop {
            if let ImportState::Finished(report) = self.next().await {
                return report;
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct ImportReporter {
    state: watch::Sender<ImportState>,
}

// The accepted operation owns progress and the map of admitted books.
tokio::task_local! {
    static CURRENT: (ImportReporter, RefCell<BTreeMap<BookId, bool>>);
}

impl ImportReporter {
    pub(crate) async fn run(&self, work: impl std::future::Future<Output = Result<ImportReport, LibraryError>>) -> ImportReport {
        use futures_util::FutureExt;
        self.progress(ImportProgress::Preparing);
        CURRENT
            .scope((self.clone(), RefCell::default()), async {
                let result = std::panic::AssertUnwindSafe(work).catch_unwind().await.unwrap_or_else(|_| Err("Import panicked before completing".into()));
                let mut report = result.unwrap_or_else(ImportReport::failed);
                CURRENT.with(|(_, books)| {
                    let books = books.borrow();
                    report.books = books.keys().copied().collect();
                    report.imported = books.values().filter(|created| **created).count();
                    report.already_present = books.len() - report.imported;
                });
                report
            })
            .await
    }

    pub(super) fn progress(&self, progress: ImportProgress) {
        self.state.send_replace(ImportState::Progress(progress));
    }

    pub(super) fn finish(&self, report: ImportReport) {
        self.state.send_replace(ImportState::Finished(Arc::new(report)));
    }
}

/// Capture on the operation task before handing work to a blocking executor.
pub(crate) fn import_progress() -> impl Fn(ImportProgress) + Send + Sync + 'static {
    let reporter = CURRENT.try_with(|(reporter, _)| reporter.clone()).ok();
    move |progress| {
        if let Some(reporter) = &reporter {
            reporter.progress(progress);
        }
    }
}

pub(crate) fn imported_book(book: BookId, created: bool) {
    let _ = CURRENT.try_with(|(_, books)| {
        books.borrow_mut().entry(book).and_modify(|previous| *previous |= created).or_insert(created);
    });
}

//! Immediate reader saves, with browser replies retained independently of views.
use crate::executor;
use crate::executor::{BackendFuture, BackendOutput};
use crate::LibraryClient;
use book_model::{layout_fraction_progress, page_progress, BookLocation};
use futures_util::FutureExt;

impl LibraryClient {
    /// Retain the library while an asynchronous save finishes.
    pub fn save<E: std::fmt::Display + BackendOutput>(&self, what: &'static str, operation: impl BackendFuture<Result<(), E>>) {
        let mut operation = Box::pin(operation);
        if let Some(result) = operation.as_mut().now_or_never() {
            if let Err(error) = result {
                log::error!("failed to {what}: {error}");
            }
            return;
        }
        let owner = self.clone();
        executor::spawn_detached(async move {
            if let Err(error) = operation.await {
                log::error!("failed to {what}: {error}");
            }
            drop(owner);
        });
    }
}

/// Renderers resolve coordinates; the backend stores the position and chapter state.
#[derive(Clone)]
pub struct ReadingPositionUpdate {
    pub position: BookLocation,
    pub percent: f32,
    pub entry: Option<BookLocation>,
}

impl ReadingPositionUpdate {
    /// Resume at a whole page; a spread reports progress at its last visible page.
    pub fn page(page: usize, count: usize, last_visible_page: usize) -> Self {
        let page = page.try_into().expect("publication page index fits u32");
        Self { position: BookLocation::Page(page), percent: page_progress(last_visible_page, count), entry: Some(BookLocation::Page(page)) }
    }

    /// The renderer reports a 0–1 layout fraction; persistence stores 0–100.
    pub fn epub(cfi: BookLocation, fraction: f32, entry: Option<BookLocation>) -> Self {
        Self { position: cfi, percent: layout_fraction_progress(fraction), entry }
    }
}

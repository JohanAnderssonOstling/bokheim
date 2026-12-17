//! UI-owned browser launching; the selected library owns downloads and imports.
use app_preferences::BrowsingPreferences;
#[cfg(not(target_arch = "wasm32"))]
use embedded_browser::{BrowserEvent, BrowserFeedback, BrowserWindow};
#[cfg(not(target_arch = "wasm32"))]
use library_backend::executor;
use library_backend::{LibraryClient, LibraryError};
#[cfg(not(target_arch = "wasm32"))]
use library_backend::{Url, executor::run_blocking};
#[cfg(not(target_arch = "wasm32"))]
use library_model::BrowserDownloadPhase;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn available() -> bool {
    executor::with_io_context(run_blocking(embedded_browser::available)).await.unwrap_or(false)
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn available() -> bool {
    false
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn open(library: LibraryClient, preferences: BrowsingPreferences) -> Result<(), LibraryError> {
    executor::with_io_context(async {
        let downloads = library.browser_downloads().await?;
        let url = Url::parse("about:blank").map_err(|error| LibraryError::from(error.to_string()))?;
        let window = embedded_browser::open(&url, "Bokheim – Browser", downloads.directory(), preferences).await?;
        attach_downloads(downloads, window);
        Ok(())
    })
    .await
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn open(_library: LibraryClient, _preferences: BrowsingPreferences) -> Result<(), LibraryError> {
    Err("the embedded browser is unavailable on this platform".into())
}

#[cfg(not(target_arch = "wasm32"))]
/// Retain the session while the window reports downloads and import results.
fn attach_downloads(downloads: std::sync::Arc<library_backend::client::BrowserDownloads>, mut window: BrowserWindow) {
    executor::spawn_detached(async move {
        let feedback = window.feedback_sender();
        while let Some(event) = window.next_event().await {
            match event {
                BrowserEvent::Downloaded { path, download } => {
                    let mut operation = downloads.import(path);
                    loop {
                        let state = operation.next().await;
                        let (update, _) = super::import_update(&download, &operation.name, &state, None);
                        let _ = feedback.send(update).await;
                        if matches!(state, library_backend::ImportState::Finished(_)) {
                            break;
                        }
                    }
                }
                BrowserEvent::CancelDownload { download } => {
                    let _ = feedback.send(BrowserFeedback { download, name: String::new(), phase: BrowserDownloadPhase::Dismissed, percent: None, message: None }).await;
                }
                BrowserEvent::Opened => {}
            }
        }
    });
}

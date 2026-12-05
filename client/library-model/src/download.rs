use content_address::BookId;
use operation_failure::Failure;
use serde::{Deserialize, Serialize};

/// Progress and completion for browser HTTP downloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserDownloadPhase {
    Preparing,
    Downloading,
    Transferring,
    Importing,
    Completed,
    CompletedWithWarnings,
    /// Why it failed, when that is known; the UI words it.
    Failed(Option<Failure>),
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownloadUpdate {
    pub download: String,
    pub name: String,
    pub phase: BrowserDownloadPhase,
    #[serde(default)]
    pub percent: Option<u8>,
    /// Localized progress or completion details supplied by the presenter.
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct DownloadProgress(f32);

impl DownloadProgress {
    pub const ZERO: Self = Self(0.0);

    pub fn from_ratio(completed: u64, total: u64) -> Self {
        if total == 0 { Self::ZERO } else { Self((completed as f32 / total as f32).clamp(0.0, 1.0)) }
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub enum DownloadState {
    NotDownloaded,
    Queued,
    Downloading(DownloadProgress),
    Downloaded,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct BookDownloadStatus {
    pub book_id: BookId,
    pub state: DownloadState,
}

impl BookDownloadStatus {
    pub fn new(book_id: BookId, state: DownloadState) -> Self {
        Self { book_id, state }
    }
}

use book_model::{BookFormat, ReadProgress, BookLocation, UnixMillis};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BookLifecycleState {
    Present,
    /// Hidden from the active library, but retained in Trash with its assets
    /// and reading state intact.
    Deleted {
        /// Set only when deleting a folder removed the final active placement.
        /// This lets any replica restore exactly the books orphaned by that
        /// folder, without reviving books trashed independently beforehand.
        origin_folder_id: Option<String>,
    },
    /// Permanently removed. Replicas retain canonical registers so an
    /// older offline `Present` value cannot resurrect the book.
    Purged,
}

/// Facts needed to reconstruct a book even when its current lifecycle is deleted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BookFacts {
    pub added_at: UnixMillis,
    pub format: BookFormat,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryLifecycleState {
    Present,
    Deleted,
    Purged,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReadingPositionState {
    pub location: BookLocation,
    pub progress: ReadProgress,
}

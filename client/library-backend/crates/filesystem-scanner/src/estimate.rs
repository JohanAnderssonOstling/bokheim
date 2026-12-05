//! Fast pre-import size estimates using the same file eligibility as scanning.

use book_model::BookFormat;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
use library_model::FolderImportEstimate;
use std::{collections::HashSet, path::PathBuf};

/// Books, their total bytes and unreadable entries under `locators`, skipping
/// hidden entries and counting a file reached twice once.
pub fn count_books(locators: Vec<String>) -> FolderImportEstimate {
    let mut estimate = FolderImportEstimate::default();
    let mut visited = HashSet::new();
    for root in locators.into_iter().map(PathBuf::from) {
        let root = match fs::canonicalize(&root) {
            Ok(root) => root,
            Err(_) => {
                estimate.unavailable += 1;
                continue;
            }
        };
        let mut entries = library_files::filesystem::walk(root);
        loop {
            let Some(entry) = entries.next() else { break };
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    estimate.unavailable += 1;
                    continue;
                }
            };
            if entry.file_name().to_string_lossy().starts_with('.') {
                if entry.is_dir() {
                    entries.skip_current_dir();
                }
                continue;
            }
            if !entry.is_file() || entry.file_name().to_str().and_then(BookFormat::from_file_name).is_none() || !visited.insert(entry.path().to_owned()) {
                continue;
            }
            match entry.length() {
                Some(length) if length > 0 => {
                    estimate.books += 1;
                    estimate.bytes = estimate.bytes.saturating_add(length);
                }
                Some(_) => {}
                None => estimate.unavailable += 1,
            }
        }
    }
    estimate
}

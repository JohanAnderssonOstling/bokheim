//! Database-backed physical placement policy: file moves, folder recovery,
//! eviction, staging and import publication. Library commands own logical edits;
//! `library-files` performs the concrete storage operations.

#[cfg(not(target_arch = "wasm32"))]
use std::{error::Error, io::ErrorKind};

mod asset_workflow;
#[cfg(not(target_arch = "wasm32"))]
mod import_directories;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "local_eviction_tests.rs"]
mod local_eviction_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(not(target_arch = "wasm32"))]
pub use import_directories::prepare_import_directories;

pub use asset_workflow::{FileScope, finish_file_changes, stage_import};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use asset_workflow::{ImportDestination, prepare_book_download, publish_import_file};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn crosses_devices(mut error: &(dyn Error + 'static)) -> bool {
    loop {
        if error.downcast_ref::<std::io::Error>().is_some_and(|error| error.kind() == ErrorKind::CrossesDevices) {
            return true;
        }
        let Some(source) = error.source() else { return false };
        error = source;
    }
}

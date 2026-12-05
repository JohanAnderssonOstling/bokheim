//! Device-local SQLite opening policy.
//!
//! Callers supply storage locators and database policy without knowing whether
//! SQLite is backed by native files or a browser-installed virtual filesystem.

pub mod fts5;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::open_existing_writable;

use rusqlite::Connection;
use std::error::Error;
use std::path::Path;
use std::time::Duration;

/// Opens a device-local database through the active platform's storage
/// implementation. Native parents are created as needed; browser locators are
/// passed directly to the SQLite VFS installed by the host.
pub fn open(path: impl AsRef<Path>, busy_timeout: Option<Duration>) -> Result<Connection, Box<dyn Error + Send + Sync>> {
    let path = path.as_ref();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let connection = Connection::open(path)?;
    if let Some(timeout) = busy_timeout {
        connection.busy_timeout(timeout)?;
    }
    Ok(connection)
}

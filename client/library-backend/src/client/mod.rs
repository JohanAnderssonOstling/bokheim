//! Client-facing library name and workflows spanning resource operations.

#[cfg(not(target_arch = "wasm32"))]
pub use crate::library::import::browser::BrowserDownloads;
pub use crate::library::LibraryHandle as LibraryClient;
#[cfg(not(target_arch = "wasm32"))]
mod transfer;
#[cfg(not(target_arch = "wasm32"))]
pub use transfer::{LibraryTransferOutcome, TransferSelection};

pub mod organization;
pub mod persistence;
pub mod undo;

use crate::executor::{self, BackendFuture, BackendOutput};
use crate::LibraryError;

impl LibraryClient {
    /// Accepted workflows retain the library and host until completion.
    pub(crate) async fn owned<T: BackendOutput>(&self, operation: impl BackendFuture<T>) -> Result<T, LibraryError> {
        executor::submit(self.clone(), operation).await.map_err(|_| LibraryError::from("library is no longer running"))
    }
}

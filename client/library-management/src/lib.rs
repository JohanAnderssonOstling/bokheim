//! Profile-wide account, registration, catalog, and storage coordination.
//! Concrete library resources and operations belong to `library-backend`.
use library_backend::{LibraryHandle, executor, library};
pub type ManagementError = Box<dyn std::error::Error + Send + Sync>;
use library_backend::{BookId, LibraryClient, LibraryId, LibrarySyncState, LibrarySyncStatus};

pub mod account;
mod catalog;
pub mod management;
pub use catalog::start as start_catalog;

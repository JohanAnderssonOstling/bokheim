//! Placements, trash, and verified copies between libraries.

mod copy;
mod placements;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod reconciliation_tests;
pub(crate) mod transfer;
mod trash;

use crate::placement::FileScope;
use super::LibraryHandle;
use crate::{BookId, DirId, LibraryError};
use library_database::{Database, DatabaseError};

impl LibraryHandle {
    /// Commit a logical edit and finish its physical changes in the same flow.
    async fn change_contents<T: Send + 'static>(
        &self, scope: impl FnOnce(&Database) -> Result<(Vec<BookId>, Vec<DirId>), DatabaseError> + Send + 'static, change: impl FnOnce(&Database) -> Result<T, DatabaseError> + Send + 'static,
    ) -> Result<T, LibraryError> {
        self.apply_contents(move |database| {
            let (books, directories) = scope(database)?;
            Ok((change(database)?, books, directories))
        })
        .await
    }

    /// The edit supplies its affected scope, including newly created folders.
    async fn apply_contents<T: Send + 'static>(&self, change: impl FnOnce(&Database) -> Result<(T, Vec<BookId>, Vec<DirId>), DatabaseError> + Send + 'static) -> Result<T, LibraryError> {
        let _storage = self.storage().await?;
        let library = &self.owner.resources;
        let (result, books, directories) = library.database.run(change).await?;
        library.finish_file_changes(FileScope::Books(books, directories)).await?;
        Ok(result)
    }
}

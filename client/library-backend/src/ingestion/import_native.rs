//! Native file copies and moves finish placement before shared admission.

use crate::LibraryError;
use crate::executor::run_blocking;
use crate::ingestion::import::ValidatedImport;
use crate::ingestion::{BookImportResult, LibraryResources, ReaderStatePreparation};
use client_platform_runtime::filesystem as fs;
use library_files::import_move::ImportMove;
use library_model::DirId;
use std::path::PathBuf;

impl LibraryResources {
    pub async fn import_stored_book(&self, parent: DirId, name: String, source: PathBuf) -> Result<BookImportResult, LibraryError> {
        self.place_import_book(parent, name, source, false, None).await
    }

    pub(crate) async fn place_import_book(&self, parent: DirId, name: String, source: PathBuf, moving: bool, reader: Option<ReaderStatePreparation>) -> Result<BookImportResult, LibraryError> {
        let name = ValidatedImport::new(parent, &name)?.file_name;
        let destination = self.import_destination(parent).await?;
        let source = run_blocking(move || {
            // Copying may follow a source symlink. Moving must retain the
            // original path so preparation can reject links and special files.
            let source = if moving { source } else { fs::canonicalize(source)? };
            ImportMove::prepare(&source)
        })
        .await??;
        let (path, copied, cleanup_error) = self.publish_import_path(parent, destination, source, moving, Some(name)).await?;
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        self.import_filesystem_book(path, copied, None, reader).await
    }
}

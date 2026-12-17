//! Download sessions retain staging until their accepted imports complete.
use super::LibraryHandle;
use crate::{ImportOperation, ImportReport, LibraryError, ROOT_DIR_ID};
use client_platform_runtime::filesystem as fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

pub struct BrowserDownloads {
    library: LibraryHandle,
    directory: TempDir,
    moving: bool,
}

impl LibraryHandle {
    pub async fn browser_downloads(&self) -> Result<Arc<BrowserDownloads>, LibraryError> {
        let storage = self.storage().await?;
        let root = storage.native_library_root();
        if !fs::is_dir(root) {
            return Err(operation_failure::OperationError::classified(operation_failure::Failure::LibraryFolderUnavailable, "this library's folder is unavailable").into());
        }
        // WebView requires ordinary paths even when the library is a document tree.
        let document_root = fs::is_document_path(root);
        let staging_root = if document_root { self.database().path().parent().ok_or("library database has no parent directory")? } else { root };
        let directory = tempfile::Builder::new().prefix(".bokheim-browser-").tempdir_in(staging_root)?;
        Ok(Arc::new(BrowserDownloads { library: self.clone(), directory, moving: !document_root }))
    }
}

impl BrowserDownloads {
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    pub fn import(self: &Arc<Self>, path: PathBuf) -> ImportOperation {
        let session = self.clone();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.library.start_import(name, None, async move {
            let path = path.canonicalize()?;
            if path.parent() != Some(session.directory.path().canonicalize()?.as_path()) || !path.is_file() {
                return Err("Browser download is outside this library's staging folder".into());
            }
            let failures = session.library.import_paths(ROOT_DIR_ID, vec![path], session.moving).await?;
            Ok(ImportReport { failures, ..Default::default() })
        })
    }
}

//! Browser selected-folder imports: each file is opened from its source,
//! staged in browser storage, and finished through the shared import path.

use std::time::Duration;

use crate::LibraryError;
use client_platform_runtime::executor::{sleep, storage_cleanup};
use client_platform_web::transport::import_io::{release_selected_files, send_selected_files, take_selected_file};
use library_model::DirId;

use crate::ingestion::{DirectoryImport, ImportFailure, ImportSource, LibraryResources};
use crate::DirectoryImportFile;

impl LibraryResources {
    pub async fn import_selected_directory(&self, parent_id: DirId, directory: DirectoryImport, create_root: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let DirectoryImport { name, directories, files } = directory;
        let selected = js_sys::Array::new();
        let mut paths = Vec::with_capacity(files.len());
        for file in files {
            selected.push(&file.source.into_file()?.into());
            paths.push(file.path);
        }
        let _selected = send_selected_files(&selected, |token| storage_cleanup(move || release_selected_files(&token))).await?;
        let mut files = paths
            .into_iter()
            .enumerate()
            .map(|(index, path)| {
                let token = _selected.id().to_owned();
                DirectoryImportFile { path, source: ImportSource::from_export(Some(Box::new(move || take_selected_file(&token, index)))) }
            })
            .collect::<Vec<_>>();
        // Yield before the single database batch so import status reaches the UI.
        sleep(Duration::ZERO).await?;
        let (parents, failed) = self.database.run(move |database| database.import_directories(parent_id, create_root.then_some(name), directories)).await?;
        let mut failures = failed.into_iter().map(|(path, error)| ImportFailure::folder(&path, &LibraryError::from(error))).collect::<Vec<_>>();
        self.events.contents_changed();
        self.requests.request_publication();
        files.retain(|file| file.path.last().is_some_and(|name| book_model::BookFormat::from_file_name(name).is_some()));
        files.sort_by(|left, right| left.path.cmp(&right.path));
        for file in files {
            let result = async {
                let (name, parent) = file.path.split_last().ok_or("import file path is empty")?;
                let parent_id = parents.get(parent).ok_or("Parent folder could not be imported")?;
                // A book already at this name was imported before: continuing an
                // import skips it without reading the file.
                if self
                    .database
                    .run({
                        let dir_id = *(parent_id);
                        let file_name = (name).to_owned();
                        move |database| database.has_book_named(&dir_id, &file_name)
                    })
                    .await?
                {
                    return Ok(());
                }
                let import = self.validate_import(parent_id, name).await?;
                // Browser storage is keyed by content, so the name needs no collision check.
                let staged = self.storage.stage_browser_file(file.source).await?;
                self.finish_import(import, staged, None).await.map(drop)
            }
            .await;
            if let Err(error) = result {
                failures.push(ImportFailure::file(&file.path, &error));
            }
        }
        Ok(failures)
    }
}

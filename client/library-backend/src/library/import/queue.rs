//! Accepted file work is serialized; catalog downloads run concurrently.
use super::operation::{import_progress, imported_book, ImportOperation, ImportReport};
use super::LibraryHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::executor::BackendTask;
use crate::executor::{self, BackendFuture};
use crate::{DirId, DirectoryImport, LibraryError};
use library_model::{BookCardRow, BookSource, CardKey, LibraryUpdate};
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

type CatalogKey = (CardKey, DirId);

pub enum ImportSelection {
    Directory {
        directory: DirectoryImport,
        create_root: bool,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Paths {
        paths: Vec<PathBuf>,
        moving: bool,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Reader {
        source: crate::ReaderImportSource,
        options: crate::ReaderImportOptions,
    },
}

impl ImportSelection {
    pub fn name(&self) -> String {
        match self {
            Self::Directory { directory, .. } => directory.name.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Paths { paths, .. } => paths.first().and_then(|path| path.file_name()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Reader { source, .. } => source.name().to_owned(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ImportQueue {
    pending: usize,
    tail: Option<ImportOperation>,
    closed: bool,
    catalog: HashMap<CatalogKey, ImportOperation>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ImportQueue {
    pub(crate) fn finish(&mut self) -> Option<BackendTask<()>> {
        self.closed = true;
        self.tail.take().map(|operation| {
            executor::spawn(async move {
                operation.result().await;
            })
        })
    }
}

impl LibraryHandle {
    pub fn submit_import(&self, parent: DirId, selection: ImportSelection) -> ImportOperation {
        let library = self.clone();
        self.start_import(selection.name(), None, async move {
            library
                .run_import(move |resources| async move {
                    let failures = match selection {
                        ImportSelection::Directory { directory, create_root } => resources.import_selected_directory(parent, directory, create_root).await?,
                        #[cfg(not(target_arch = "wasm32"))]
                        ImportSelection::Paths { paths, moving } => resources.import_paths(parent, paths, moving).await?,
                        #[cfg(not(target_arch = "wasm32"))]
                        ImportSelection::Reader { source, options } => return crate::ingestion::reader_import::import_reader(&resources, source, options).await,
                    };
                    Ok(ImportReport { failures, ..Default::default() })
                })
                .await
        })
    }

    pub fn submit_catalog_import(&self, parent: DirId, book: BookCardRow) -> ImportOperation {
        let library = self.clone();
        self.start_import(book.title, Some((book.source.key(), parent)), async move {
            let book = library.import_book_source(parent, book.source, import_progress()).await?;
            imported_book(book, false);
            Ok(ImportReport::default())
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn submit_stored_book(&self, parent: DirId, name: String, path: PathBuf) -> ImportOperation {
        let library = self.clone();
        self.start_import(name.clone(), None, async move {
            library.import_stored_book(parent, name, path).await?;
            Ok(ImportReport::default())
        })
    }

    /// The work owns its inputs and library until completion, independently of observers.
    pub(crate) fn start_import(&self, name: String, catalog: Option<CatalogKey>, work: impl BackendFuture<Result<ImportReport, LibraryError>>) -> ImportOperation {
        let mut queue = self.owner.imports.lock().expect("library import queue");
        if queue.closed {
            return ImportOperation::failed(name, "Library is closing".into());
        }
        if let Some(existing) = catalog.and_then(|key| queue.catalog.get(&key)) {
            return existing.clone();
        }
        let (operation, reporter) = ImportOperation::new(name, if catalog.is_some() { 0 } else { queue.pending });
        let previous = if let Some(key) = catalog {
            queue.catalog.insert(key, operation.clone());
            self.owner.resources.events.publish(LibraryUpdate::CatalogImportsChanged);
            None
        } else {
            queue.pending += 1;
            queue.tail.replace(operation.clone())
        };
        let library = self.clone();
        executor::spawn_detached(async move {
            if let Some(previous) = previous {
                previous.result().await;
            }
            let report = reporter.run(work).await;
            let mut queue = library.owner.imports.lock().expect("library import queue");
            if let Some((source, parent)) = catalog {
                queue.catalog.remove(&(source, parent));
                library.owner.resources.events.finish_catalog_import(source, report.failures.is_empty());
            } else {
                queue.pending -= 1;
                if queue.pending == 0 {
                    queue.tail = None;
                }
            }
            reporter.finish(report);
        });
        operation
    }

    pub fn catalog_book_held(&self, source: BookSource) -> bool {
        match source {
            BookSource::Library { .. } => true,
            BookSource::ExternalCatalog { downloadable: false, .. } => false,
            _ => self.owner.resources.events.catalog_book_held(source.key()),
        }
    }

    pub fn catalog_import_pending(&self, source: BookSource, destination: DirId) -> bool {
        self.owner.imports.lock().expect("library import queue").catalog.contains_key(&(source.key(), destination))
    }
}

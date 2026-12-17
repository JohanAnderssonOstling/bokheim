//! Native file and folder imports from filesystem paths or picker entries.
//! Place external files on disk, then import them in place.

use crate::placement::{FileScope, ImportDestination};
use client_platform_runtime::filesystem as fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use filesystem_scanner::discovery::{audiobook_member, supported};
use library_files::filesystem::fingerprint;
use library_files::import_move::ImportMove;
use library_model::{BookContent, CopiedFileContent, DirId, ImportProgress};

use crate::LibraryError;
use client_platform_runtime::executor::{run_blocking, storage_cleanup};
use library_model::filenames;

use crate::ingestion::{DirectoryImport, ImportFailure, LibraryResources};

impl LibraryResources {
    pub(crate) async fn import_destination(&self, parent: DirId) -> Result<PathBuf, LibraryError> {
        crate::placement::finish_file_changes(&self.storage, &self.database, FileScope::Directories(vec![parent])).await.1?;
        self.prepared_import_destination(parent).await
    }

    /// Resolve a destination whose directory recovery is already complete.
    /// Keep current liveness and storage checks when a batch reuses it.
    pub(crate) async fn prepared_import_destination(&self, parent: DirId) -> Result<PathBuf, LibraryError> {
        if !self.storage.root_available() {
            return Err(LibraryError::from("library storage is unavailable"));
        }
        let root = fs::canonicalize(Path::new(&self.storage.native_library_root()))?;
        let relative = self.database.query(move |database| database.native_directory_path(parent)).await?.ok_or("destination folder no longer exists")?;
        Ok(root.join(relative))
    }

    /// Complete a file move or copy before discovery and inspection.
    pub(crate) async fn publish_import_path(&self, parent: DirId, destination: PathBuf, mut source: ImportMove, moving: bool, name: Option<String>) -> Result<(PathBuf, Option<CopiedFileContent>, Option<LibraryError>), LibraryError> {
        let root = fs::canonicalize(self.storage.native_library_root())?;
        let root_access = Arc::new(self.storage.lock_root_shared().await);
        let copying = !moving && (name.is_some() || source.path().parent() != Some(destination.as_path()));
        for copy in [copying, true] {
            if copy {
                let directory = destination.clone();
                let updates = crate::library::import::operation::import_progress();
                let access = root_access.clone();
                let hash_content = name.is_some();
                source = run_blocking(move || {
                    let _root = access;
                    let name = source.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
                    source.copy_for_publication(&directory, hash_content, &mut |copied_bytes, total_bytes| {
                        updates(ImportProgress::Copying { name: name.clone(), copied_bytes, total_bytes });
                    })?;
                    Ok::<_, LibraryError>(source)
                })
                .await??;
            }
            // Match copied bytes before entering the library writer. The shared
            // placement code retains a revision guard for an existing copy.
            let reuse = if let (Some(name), Some(checksum)) = (name.clone(), source.copied_checksum()) {
                let (destination, occupied) = self.database.query(move |database| ImportDestination::resolve(database, parent, name, checksum, None)).await?;
                let store = self.storage.clone();
                let relative = destination.relative.clone();
                let existing = run_blocking(move || store.prepare_placement(&BookContent { checksums: vec![checksum], recordings: Vec::new() }, &relative, &occupied, &[], std::iter::empty())).await??;
                Some((destination, existing))
            } else {
                None
            };
            let directory = destination.clone();
            let root = root.clone();
            let assets = self.storage.clone();
            let access = root_access.clone();
            let name = name.clone();
            let (result, returned) = self
                .database
                .run(move |database| {
                    let result = (|| -> Result<_, LibraryError> {
                        if !assets.root_available() || database.native_directory_path(parent)?.map(|path| root.join(path)).as_ref() != Some(&directory) {
                            return Err(LibraryError::from("destination folder changed during import; retry"));
                        }
                        let (name, occupied, existing) = match reuse {
                            Some((destination, existing)) => {
                                destination.validate(database)?;
                                let occupied = destination.occupied(database)?;
                                (Some(destination.relative.file_name().to_owned()), occupied, existing)
                            }
                            None => (name, database.shared_occupied_file_names(&parent)?, None),
                        };
                        let (path, checksum) = match existing {
                            Some(mut existing) => (root.join(existing.publish(&assets, &occupied)?.relative_path.trim_start_matches('/')), None),
                            None => (source.publish(&directory, &occupied, name.as_deref())?, source.copied_checksum()),
                        };
                        let revision = fingerprint(&path)?;
                        Ok((path, revision, checksum.map(|checksum| CopiedFileContent { checksum, fingerprint: revision })))
                    })();
                    match result {
                        Ok(value) => Ok((Some(value), source)),
                        Err(error) if !copy && crate::placement::crosses_devices(error.as_ref()) => Ok((None, source)),
                        Err(error) => {
                            storage_cleanup(move || {
                                let _root = access;
                                drop(source);
                            });
                            Err(error)
                        }
                    }
                })
                .await?;
            source = returned;
            if let Some((path, revision, copied)) = result {
                let published = path.clone();
                let cleanup_error = run_blocking(move || {
                    if copy && moving {
                        source.remove_source(&published, revision)
                    } else {
                        drop(source);
                        Ok(())
                    }
                })
                .await?
                .err()
                .map(LibraryError::from);
                return Ok((path, copied, cleanup_error));
            }
        }
        unreachable!("the copy attempt returns its result")
    }

    /// Reader-backed picker entries are copied into hidden staging first, then
    /// go through the same placement and in-place import as filesystem drops.
    /// A copy failure discards the whole staged selection before publication.
    pub async fn import_selected_directory(&self, parent: DirId, directory: DirectoryImport, create_root: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let destination = self.import_destination(parent).await?;
        let staging = tempfile::Builder::new().prefix(".bokheim-copy-").tempdir_in(destination)?;
        let payload = if create_root { staging.path().join(filenames::validate_component(&directory.name)?) } else { staging.path().to_owned() };
        fs::create_dir_all(&payload)?;
        for path in directory.directories {
            fs::create_dir_all(selected_path(&payload, &path)?)?;
        }
        let mut failures = Vec::new();
        for file in directory.files {
            if !selected_folder_file_supported(&file.path) {
                continue;
            }
            let path = selected_path(&payload, &file.path)?;
            // The earlier file with this path stays; only a failed copy is removed.
            let error = if path.try_exists()? {
                LibraryError::from("duplicate selected file path")
            } else {
                let copied = path.clone();
                let copy = async {
                    let mut reader = file.source.open().await?;
                    run_blocking(move || -> io::Result<()> {
                        fs::create_dir_all(copied.parent().ok_or_else(|| Error::other("selected file has no parent"))?)?;
                        let mut writer = fs::OpenOptions::new().write(true).create_new(true).open(copied)?;
                        io::copy(&mut reader, &mut writer)?;
                        Ok(())
                    })
                    .await?
                    .map_err(LibraryError::from)
                };
                let Err(error) = copy.await else { continue };
                fs::remove_file(&path).or_else(|error| if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) })?;
                error
            };
            // An audiobook missing a track would be imported incomplete.
            if audiobook_member(&path) {
                return Ok(vec![ImportFailure::file(&file.path, &error)]);
            }
            // A failed book stays out of the library; the rest still imports.
            failures.push(ImportFailure::file(&file.path, &error));
        }
        let paths = if create_root {
            vec![payload]
        } else {
            // Loose tracks and sidecars belong to their enclosing folder;
            // they are not standalone books when importing only its contents.
            fs::read_dir(&payload)?.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>()?.into_iter().filter(|path| fs::is_dir(path) || supported(path)).collect()
        };
        // Staging is on the destination filesystem: this publishes by rename,
        // without copying again, before book inspection starts.
        failures.extend(self.place_and_import_paths(parent, paths, true).await?);
        Ok(failures)
    }

    pub async fn import_paths(&self, parent: DirId, paths: Vec<PathBuf>, moving: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        self.place_and_import_paths(parent, paths, moving).await
    }

    /// Publish completed picker copies before inspection so failed books remain
    /// available for retry and normal folder scanning.
    async fn place_and_import_paths(&self, parent: DirId, paths: Vec<PathBuf>, moving: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let destination = self.import_destination(parent).await?;
        let mut placed = Vec::new();
        let mut failures = Vec::new();
        for path in paths {
            let result = async {
                if !(fs::is_dir(&path) || supported(&path)) {
                    return Err(LibraryError::from("not a supported book or folder"));
                }
                let original = path.clone();
                let source = run_blocking(move || ImportMove::prepare(&original)).await??;
                let (published, _, cleanup_error) = self.publish_import_path(parent, destination.clone(), source, moving, None).await?;
                placed.push(published);
                if let Some(error) = cleanup_error {
                    return Err(error);
                }
                Ok::<_, LibraryError>(())
            }
            .await;
            if let Err(error) = result {
                failures.push(failure(&path, &error));
            }
        }
        failures.extend(self.import_filesystem_paths(placed).await?);
        Ok(failures)
    }
}

/// Keep the tracks and sidecars until the staged tree can be classified as
/// an audiobook or a regular folder containing individual books.
fn selected_folder_file_supported(path: &[String]) -> bool {
    let Some(name) = path.last() else { return false };
    let path = Path::new(name);
    supported(path) || audiobook_member(path)
}

fn failure(path: &Path, message: &(impl operation_failure::Classified + ?Sized)) -> ImportFailure {
    ImportFailure::file(&[path.to_string_lossy().into_owned()], message)
}

fn selected_path(root: &Path, components: &[String]) -> Result<PathBuf, LibraryError> {
    if components.is_empty() {
        return Err(LibraryError::from("selected path is empty"));
    }
    let mut path = root.to_owned();
    for component in components {
        path.push(filenames::validate_component(component)?);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingestion::reader_import::test_importer as importer;
    use std::sync::Arc;

    use library_model::ROOT_DIR_ID;

    #[tokio::test]
    async fn moved_loose_book_is_registered_without_copying() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let mut importer = importer(root.path()).await;

        let source = external.path().join("book.epub");
        fs::write(&source, include_bytes!("../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub")).unwrap();
        #[cfg(unix)]
        let inode = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&source).unwrap().ino()
        };
        let failures = importer.import_paths(ROOT_DIR_ID, vec![source.clone()], true).await.unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!source.exists());
        assert!(
            importer
                .database
                .run({
                    let file_name = ("book.epub").to_owned();
                    move |database| database.has_book_named(&ROOT_DIR_ID, &file_name)
                })
                .await
                .unwrap()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(root.path().join("book.epub")).unwrap().ino(), inode);
        }
    }

    #[tokio::test]
    async fn invalid_loose_book_move_stays_unregistered_at_destination() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let mut importer = importer(root.path()).await;

        let source = external.path().join("invalid.epub");
        fs::write(&source, b"invalid EPUB").unwrap();
        let failures = importer.import_paths(ROOT_DIR_ID, vec![source.clone()], true).await.unwrap();
        assert_eq!(failures.len(), 1);
        assert!(!source.exists());
        assert_eq!(fs::read(root.path().join("invalid.epub")).unwrap(), b"invalid EPUB");
        assert!(
            !importer
                .database
                .run({
                    let file_name = ("invalid.epub").to_owned();
                    move |database| database.has_book_named(&ROOT_DIR_ID, &file_name)
                })
                .await
                .unwrap()
        );
    }
}

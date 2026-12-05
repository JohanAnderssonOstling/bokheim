//! Native file and folder imports from filesystem paths or picker entries.
//! Place external files on disk, then import them in place.

use client_platform_runtime::filesystem as fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};

use filesystem_scanner::discovery::{audiobook_member, is_audiobook_folder_in_walk, next_book_entry, supported};
use library_files::filesystem::copy_into_directory;
use library_files::filesystem::walk;
use library_files::import_move::ImportMove;
use library_model::{DirId, ImportProgress};

use crate::LibraryError;
use client_platform_runtime::executor::run_blocking;
use library_model::filenames;

use crate::ingestion::import::validate_import_destination;
use crate::ingestion::{DirectoryImport, ImportFailure, LibraryResources};

impl LibraryResources {
    pub(crate) async fn import_destination(&self, parent: DirId) -> Result<PathBuf, LibraryError> {
        validate_import_destination(&self.database, &parent).await?;
        if !self.storage.root_available() {
            return Err(LibraryError::from("library storage is unavailable"));
        }
        crate::placement::prepare_directories(&self.storage, &self.database, &[parent]).await?;
        self.prepared_import_destination(parent).await
    }

    /// Resolve a destination whose directory recovery is already complete.
    /// Keep current liveness and storage checks when a batch reuses it.
    pub(crate) async fn prepared_import_destination(&self, parent: DirId) -> Result<PathBuf, LibraryError> {
        validate_import_destination(&self.database, &parent).await?;
        if !self.storage.root_available() {
            return Err(LibraryError::from("library storage is unavailable"));
        }
        let root = fs::canonicalize(Path::new(&self.storage.native_library_root()))?;
        let relative = self.database.run(move |database| database.native_directory_path(parent)).await?.ok_or("destination folder no longer exists")?;
        Ok(root.join(relative))
    }

    /// Reader-backed picker entries are copied into hidden staging first, then
    /// go through the same placement and in-place import as filesystem drops.
    pub async fn import_selected_directory(&self, parent: DirId, directory: DirectoryImport, create_root: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let destination = self.import_destination(parent).await?;
        let staging = tempfile::Builder::new().prefix(".bokheim-copy-").tempdir_in(destination)?;
        let payload = if create_root { staging.path().join(filenames::validate_component(&directory.name)?) } else { staging.path().to_owned() };
        fs::create_dir_all(&payload)?;
        for path in directory.directories {
            fs::create_dir_all(selected_path(&payload, &path)?)?;
        }
        let mut failures = Vec::new();
        let mut failed_members = Vec::new();
        for file in directory.files {
            if !selected_folder_file_supported(&file.path) {
                continue;
            }
            let path = selected_path(&payload, &file.path)?;
            if path.try_exists()? {
                failures.push(ImportFailure::file(&file.path, "duplicate selected file path"));
                if audiobook_member(&path) {
                    failed_members.push(path);
                }
                continue;
            }
            let copied_path = path.clone();
            let result = async {
                let mut reader = file.source.open().await?;
                run_blocking(move || -> io::Result<()> {
                    fs::create_dir_all(copied_path.parent().ok_or_else(|| Error::other("selected file has no parent"))?)?;
                    let mut writer = fs::OpenOptions::new().write(true).create_new(true).open(copied_path)?;
                    io::copy(&mut reader, &mut writer)?;
                    Ok(())
                })
                .await?
                .map_err(LibraryError::from)
            }
            .await;
            if let Err(error) = result {
                // A failed copy stays hidden; publish only completed entries.
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                failures.push(ImportFailure::file(&file.path, &error));
                if audiobook_member(&path) {
                    failed_members.push(path);
                }
            }
        }
        if !failed_members.is_empty() {
            let complete = run_blocking({
                let payload = payload.clone();
                move || discard_incomplete_audiobooks(&payload, &failed_members)
            })
            .await??;
            if !complete {
                return Ok(failures);
            }
        }
        let paths = if create_root {
            vec![payload]
        } else {
            // Loose tracks and sidecars belong to their enclosing folder;
            // they are not standalone books when importing only its contents.
            fs::read_dir(&payload)?.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<Vec<_>>>()?.into_iter().filter(|path| fs::is_dir(&path) || supported(path)).collect()
        };
        // Staging is on the destination filesystem: this publishes by rename,
        // without copying again, before book inspection starts.
        failures.extend(self.place_and_import_paths(parent, paths, true).await?);
        Ok(failures)
    }

    pub async fn import_paths(&self, parent: DirId, paths: Vec<PathBuf>, moving: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let destination = self.import_destination(parent).await?;
        let mut failures = Vec::new();
        for path in paths {
            let already_here = fs::canonicalize(&path).ok().and_then(|path| path.parent().map(Path::to_owned)).as_deref() == Some(destination.as_path());
            let result =
                if moving && fs::is_file(&path) && supported(&path) && !already_here { self.move_book_from_path(parent, &path).await.map(|_| Vec::new()) } else { self.place_and_import_paths(parent, vec![path.clone()], moving).await };
            match result {
                Ok(imported) => failures.extend(imported),
                Err(error) => failures.push(failure(&path, &error)),
            }
        }
        Ok(failures)
    }

    /// Publish completed picker copies before inspection so failed books remain
    /// available for retry and normal folder scanning.
    async fn place_and_import_paths(&self, parent: DirId, paths: Vec<PathBuf>, moving: bool) -> Result<Vec<ImportFailure>, LibraryError> {
        let destination = self.import_destination(parent).await?;
        let occupied = self.database.run(move |database| database.shared_occupied_file_names(&parent)).await?;
        // Place the complete selection on disk before inspecting any books.
        let updates = crate::library::import::operation::import_progress();
        let (placed, cleanup, mut failures) = run_blocking(move || -> Result<_, LibraryError> {
            let mut placed = Vec::new();
            let mut cleanup = Vec::new();
            let mut failures = Vec::new();
            for path in paths {
                let mut progress = |path: &Path, copied_bytes, total_bytes| {
                    updates(ImportProgress::Copying { name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), copied_bytes, total_bytes });
                };
                let result = if !(fs::is_dir(&path) || supported(&path)) {
                    Err(io::Error::other("not a supported book or folder"))
                } else if moving {
                    ImportMove::prepare(&path).and_then(|source| source.publish(&destination, &occupied, &mut |copied, total| progress(&path, copied, total)))
                } else {
                    copy_into_directory(&path, &destination, &occupied, &mut progress).map(|path| (path, None))
                };
                match result {
                    Ok((path, source)) => {
                        if let Some(source) = source {
                            cleanup.push((path.clone(), source));
                        }
                        placed.push(path);
                    }
                    Err(error) => failures.push(failure(&path, &LibraryError::from(error))),
                }
            }
            Ok((placed, cleanup, failures))
        })
        .await??;
        failures.extend(self.import_filesystem_paths(placed).await?);
        // Cross-filesystem sources remain until the whole imported tree is
        // registered. Same-filesystem moves have already finished by rename.
        if failures.is_empty() {
            for (published, source) in cleanup {
                let original = source.path().to_owned();
                let result = run_blocking(move || {
                    // Registration can create folder identity markers.
                    let revision = library_files::filesystem::fingerprint(&published)?;
                    source.remove_source(&published, revision)
                })
                .await?;
                if let Err(error) = result {
                    failures.push(failure(&original, &LibraryError::from(error)));
                }
            }
        }
        Ok(failures)
    }
}

/// Find the indivisible audio trees while picker copies are still hidden.
/// Classification errors conservatively retain the affected tree in staging.
fn audiobook_roots(root: &Path) -> Result<Vec<PathBuf>, LibraryError> {
    let mut walk = walk(root);
    if is_audiobook_folder_in_walk(&mut walk, root).unwrap_or(true) {
        return Ok(vec![root.to_owned()]);
    }
    let mut roots = Vec::new();
    while let Some(entry) = next_book_entry(&mut walk) {
        let entry = entry?;
        if entry.is_dir() && is_audiobook_folder_in_walk(&mut walk, entry.path()).unwrap_or(true) {
            roots.push(entry.path().to_owned());
            walk.skip_current_dir();
        }
    }
    Ok(roots)
}

/// Drop only the affected audiobooks while their copies are still hidden.
/// Checking the grouped inventory also catches failures in numbered discs.
/// A false result leaves the entire selected audiobook for staging cleanup.
fn discard_incomplete_audiobooks(payload: &Path, failed_members: &[PathBuf]) -> Result<bool, LibraryError> {
    loop {
        let candidates = audiobook_roots(payload)?;
        let mut discarded = false;
        for path in candidates {
            if !fs::is_dir(&path) || !failed_members.iter().any(|member| member.starts_with(&path)) {
                continue;
            }
            if path == payload {
                return Ok(false);
            }
            fs::remove_dir_all(path)?;
            discarded = true;
        }
        if !discarded {
            return Ok(true);
        }
        // Removing a child may make its parent look like one audiobook.
        // Check the final tree before allowing it out of staging as well.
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
    async fn invalid_loose_book_move_restores_its_source() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let mut importer = importer(root.path()).await;

        let source = external.path().join("invalid.epub");
        fs::write(&source, b"invalid EPUB").unwrap();
        let failures = importer.import_paths(ROOT_DIR_ID, vec![source.clone()], true).await.unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(fs::read(source).unwrap(), b"invalid EPUB");
        assert!(!root.path().join("invalid.epub").exists());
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

    #[test]
    fn dropped_inventory_distinguishes_audiobooks_from_mixed_folders() {
        let root = tempfile::tempdir().unwrap();
        let mixed = root.path().join("Mixed");
        let audio = mixed.join("Audio");
        fs::create_dir_all(&audio).unwrap();
        fs::write(mixed.join("book.epub"), b"book").unwrap();
        fs::write(mixed.join("sample.mp3"), b"audio").unwrap();
        fs::write(audio.join("01.mp3"), b"audio").unwrap();
        fs::write(audio.join("notes.txt"), b"sidecar").unwrap();

        assert_eq!(audiobook_roots(root.path()).unwrap(), vec![audio]);
    }

    #[test]
    fn irrelevant_cue_errors_do_not_hide_regular_folder_books() {
        let root = tempfile::tempdir().unwrap();
        let mixed = root.path().join("Mixed");
        fs::create_dir(&mixed).unwrap();
        fs::write(mixed.join("book.epub"), b"book").unwrap();
        fs::write(mixed.join("sample.mp3"), b"audio").unwrap();
        fs::write(mixed.join("first.cue"), b"cue").unwrap();
        fs::write(mixed.join("second.cue"), b"cue").unwrap();

        assert!(audiobook_roots(root.path()).unwrap().is_empty());
    }
}

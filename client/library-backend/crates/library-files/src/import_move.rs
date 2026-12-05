//! Native import moves keep their source until final publication. Only
//! cross-filesystem copies need disposable temporary storage.

use client_platform_native::file_fingerprint::file_identity;
use client_platform_native::filesystem::sync_directory;
use client_platform_runtime::filesystem::{self as fs, OpenOptions};
use fs2::FileExt;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::filesystem::{fingerprint, rename_into_directory, staged_copy, walk, COPY_PREFIX};

/// The original source revision, retained only until publication or removal.
/// Completed publications stay in place if later database work fails.
pub struct ImportMove {
    source: PathBuf,
    revision: u64,
    directory_revision: Option<BTreeMap<PathBuf, Option<u64>>>,
}

impl ImportMove {
    pub fn prepare(source: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(source)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::other("only regular files and folders can be moved into a library"));
        }
        let source = fs::canonicalize(source)?;
        Ok(Self { revision: fingerprint(&source)?, source, directory_revision: None })
    }

    pub fn path(&self) -> &Path {
        &self.source
    }

    fn check_source(&self) -> io::Result<()> {
        if fingerprint(&self.source)? != self.revision {
            return Err(io::Error::other("source changed during import; original source retained"));
        }
        if let Some(revision) = &self.directory_revision {
            if folder_revision(&self.source)? != *revision {
                return Err(io::Error::other("source folder changed during import; original folder retained"));
            }
        }
        Ok(())
    }

    pub fn publish(mut self, directory: &Path, occupied: &[String], progress: &mut dyn FnMut(u64, u64)) -> io::Result<(PathBuf, Option<Self>)> {
        let identity = entry_identity(&self.source)?;
        self.check_source()?;
        let (path, identity, copied) = match rename_into_directory(&self.source, directory, occupied) {
            Ok(path) => (path, identity, false),
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                if fs::is_dir(&self.source) {
                    self.directory_revision = Some(folder_revision(&self.source)?);
                }
                let staging = staged_copy(&self.source, directory, &mut |_, copied, total| progress(copied, total))?;
                self.check_source()?;
                let identity = entry_identity(&staging.path)?;
                let path = rename_into_directory(&staging.path, directory, occupied)?;
                (path, identity, true)
            }
            Err(error) => return Err(error),
        };
        if path == self.source {
            return Ok((path, None));
        }
        if entry_identity(&path)? != identity {
            return Err(io::Error::other("source was replaced during publication"));
        }
        if fs::is_file(&path) {
            OpenOptions::new().read(true).write(cfg!(windows)).open(&path)?.sync_all()?;
        }
        sync_directory(directory)?;
        if !copied {
            sync_directory(self.source.parent().unwrap())?;
        }
        Ok((path, copied.then_some(self)))
    }

    /// Called only after the destination and its metadata have committed.
    /// A changed source or destination keeps the original available.
    pub fn remove_source(self, destination: &Path, revision: u64) -> io::Result<()> {
        if destination != self.source {
            self.check_source()?;
            if fingerprint(destination)? != revision {
                return Err(io::Error::other("published file changed; original source retained"));
            }
            if self.directory_revision.is_some() {
                fs::remove_dir_all(&self.source)?;
            } else {
                fs::remove_file(&self.source)?;
            }
            sync_directory(self.source.parent().unwrap())?;
        }
        Ok(())
    }
}

fn entry_identity(path: &Path) -> io::Result<Option<[u64; 2]>> {
    // Provider directory IDs may change on rename and cannot be opened as files.
    // Their source is checked through its revision and copied tree instead.
    if fs::is_document_path(path) && fs::is_dir(path) {
        return Ok(None);
    }
    file_identity(path).map(Some)
}

fn folder_revision(root: &Path) -> io::Result<BTreeMap<PathBuf, Option<u64>>> {
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other("source is not a regular folder"));
    }
    let mut revision = BTreeMap::new();
    let mut entries = walk(root);
    while let Some(entry) = entries.next() {
        let entry = entry?;
        if entry.is_symlink() || !(entry.is_dir() || entry.is_file()) {
            return Err(io::Error::other("cannot move symbolic links or special files"));
        }
        revision.insert(entry.path().to_owned(), if entry.is_file() { Some(fingerprint(entry.path())?) } else { None });
    }
    Ok(revision)
}

/// Called by the existing folder walk. Only the new disposable-copy format is
/// eligible; older staging can contain the original and must never be deleted.
pub fn discard_abandoned_copy(directory: &Path) -> io::Result<()> {
    if !directory.file_name().is_some_and(|name| name.to_string_lossy().starts_with(COPY_PREFIX)) {
        return Ok(());
    }
    let lease = match OpenOptions::new().read(true).write(true).open(directory.join("copy.lock")) {
        Ok(lease) => lease,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    match FileExt::try_lock_exclusive(&lease) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::WouldBlock || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => return Ok(()),
        Err(error) => return Err(error),
    }
    drop(lease);
    match fs::remove_dir_all(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_leaves_source_in_place() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        fs::create_dir(&destination).unwrap();
        let source = root.path().join("book.epub");
        fs::write(&source, b"original").unwrap();
        {
            let claimed = ImportMove::prepare(&source).unwrap();
            assert_eq!(fs::read(claimed.path()).unwrap(), b"original");
        }
        assert_eq!(fs::read(source).unwrap(), b"original");
    }

    #[test]
    fn direct_rename_keeps_a_replacement_at_the_old_source_path() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        fs::create_dir(&destination).unwrap();
        let source = root.path().join("book.epub");
        fs::write(&source, b"original").unwrap();
        let claimed = ImportMove::prepare(&source).unwrap();
        let (published, cleanup) = claimed.publish(&destination, &[], &mut |_, _| {}).unwrap();
        fs::write(&source, b"replacement").unwrap();
        assert!(cleanup.is_none());
        assert_eq!(fs::read(source).unwrap(), b"replacement");
        assert_eq!(fs::read(published).unwrap(), b"original");
    }

    #[test]
    fn dropping_cleanup_keeps_the_published_file() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        fs::create_dir(&destination).unwrap();
        let source = root.path().join("book.epub");
        fs::write(&source, b"original").unwrap();
        let claimed = ImportMove::prepare(&source).unwrap();
        let (published, cleanup) = claimed.publish(&destination, &[], &mut |_, _| {}).unwrap();
        drop(cleanup);
        assert!(!source.exists());
        assert_eq!(fs::read(published).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn move_preserves_the_source_inode() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        fs::create_dir(&destination).unwrap();
        let source = root.path().join("book.epub");
        fs::write(&source, b"original").unwrap();
        let inode = fs::metadata(&source).unwrap().ino();
        let claimed = ImportMove::prepare(&source).unwrap();
        let (published, cleanup) = claimed.publish(&destination, &[], &mut |_, _| {}).unwrap();
        assert!(cleanup.is_none());
        assert_eq!(fs::metadata(published).unwrap().ino(), inode);
    }
}

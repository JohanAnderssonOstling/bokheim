//! Native import moves keep their source until final publication. Only
//! cross-filesystem copies need disposable temporary storage.

use client_platform_native::file_fingerprint::file_identity;
use client_platform_native::filesystem::sync_directory;
use client_platform_runtime::filesystem::{self as fs, OpenOptions};
use content_address::ContentHash;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::filesystem::{CopyStaging, fingerprint, rename_import_entry, staged_copy, walk};

/// The original source revision, retained only until publication or removal.
/// Completed publications stay in place if later database work fails.
pub struct ImportMove {
    source: PathBuf,
    revision: u64,
    directory_revision: Option<BTreeMap<PathBuf, Option<u64>>>,
    staging: Option<CopyStaging>,
}

impl ImportMove {
    pub fn prepare(source: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(source)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::other("only regular files and folders can be moved into a library"));
        }
        let source = fs::canonicalize(source)?;
        if metadata.is_file() {
            OpenOptions::new().read(true).write(cfg!(windows)).open(&source)?.sync_all()?;
        }
        Ok(Self { revision: fingerprint(&source)?, source, directory_revision: None, staging: None })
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

    /// Expensive copy and source validation run before reserving publication.
    pub fn copy_for_publication(&mut self, directory: &Path, hash_content: bool, progress: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
        if fs::is_dir(&self.source) {
            self.directory_revision = Some(folder_revision(&self.source)?);
        }
        let staging = staged_copy(&self.source, directory, hash_content, progress)?;
        self.check_source()?;
        self.staging = Some(staging);
        Ok(())
    }

    pub fn copied_checksum(&self) -> Option<ContentHash> {
        self.staging.as_ref().and_then(|staging| staging.content.map(|content| content.checksum))
    }

    /// Publish only by rename. The caller handles EXDEV by preparing a copy
    /// outside admission, then validates the destination again before retrying.
    pub fn publish(&mut self, directory: &Path, occupied: &[String], name: Option<&str>) -> io::Result<PathBuf> {
        let source = self.staging.as_ref().map_or(self.source.as_path(), |staging| staging.path.as_path());
        if let Some(revision) = self.staging.as_ref().map_or(Some(self.revision), |staging| staging.content.map(|content| content.fingerprint)) {
            if fingerprint(source)? != revision {
                return Err(io::Error::other("source changed during import; original source retained"));
            }
        }
        let identity = entry_identity(source)?;
        let path = rename_import_entry(source, directory, occupied, name)?;
        if path == self.source {
            return Ok(path);
        }
        if entry_identity(&path)? != identity {
            return Err(io::Error::other("source was replaced during publication"));
        }
        sync_directory(directory)?;
        if self.staging.is_none() {
            sync_directory(self.source.parent().unwrap())?;
        }
        Ok(path)
    }

    /// Remove the original only after file publication has completed.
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
        let mut claimed = ImportMove::prepare(&source).unwrap();
        let published = claimed.publish(&destination, &[], None).unwrap();
        fs::write(&source, b"replacement").unwrap();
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
        let mut claimed = ImportMove::prepare(&source).unwrap();
        let published = claimed.publish(&destination, &[], None).unwrap();
        drop(claimed);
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
        let mut claimed = ImportMove::prepare(&source).unwrap();
        let published = claimed.publish(&destination, &[], None).unwrap();
        assert_eq!(fs::metadata(published).unwrap().ino(), inode);
    }
}

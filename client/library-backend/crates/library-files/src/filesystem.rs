//! Concrete native filesystem access for a library root.
//!
//! This module deliberately exposes bytes, paths, and directory entries only.
//! It does not classify books or persist scan decisions.

use audiobook_folder::FolderInventory;
use client_platform_native::filesystem::retry_transient;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::temporary;
use client_platform_runtime::filesystem::{self as fs, File};
use fs2::FileExt;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, Error, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct DirectoryWalk {
    levels: Vec<std::vec::IntoIter<io::Result<DirectoryEntry>>>,
    descend: Option<(PathBuf, usize)>,
    observed: HashMap<PathBuf, Vec<fs::DirEntry>>,
}

pub struct DirectoryEntry {
    path: PathBuf,
    file_name: std::ffi::OsString,
    directory: bool,
    file: bool,
    symlink: bool,
    depth: usize,
    length: Option<u64>,
}

impl DirectoryEntry {
    fn observe(entry: fs::DirEntry, depth: usize) -> io::Result<Self> {
        let kind = entry.file_type()?;
        Ok(Self { path: entry.path(), file_name: entry.file_name(), directory: kind.is_dir(), file: kind.is_file(), symlink: kind.is_symlink(), depth, length: entry.metadata().ok().map(|metadata| metadata.len()) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn file_name(&self) -> &OsStr {
        &self.file_name
    }
    pub fn is_dir(&self) -> bool {
        self.directory
    }
    pub fn is_file(&self) -> bool {
        self.file
    }
    pub fn is_symlink(&self) -> bool {
        self.symlink
    }
    pub fn depth(&self) -> usize {
        self.depth
    }
    /// `None` means the entry could not be stat'ed without aborting the walk.
    pub fn length(&self) -> Option<u64> {
        self.length
    }
}

impl DirectoryWalk {
    pub fn next(&mut self) -> Option<Result<DirectoryEntry, Error>> {
        loop {
            if let Some((path, depth)) = self.descend.take() {
                let observed = self.observed.remove(&path);
                let entries = match observed {
                    Some(entries) => entries.into_iter().map(|entry| DirectoryEntry::observe(entry, depth)).collect::<Vec<_>>(),
                    None => match fs::read_dir(&path) {
                        Ok(entries) => entries.map(|entry| entry.and_then(|entry| DirectoryEntry::observe(entry, depth))).collect(),
                        Err(_) if depth == 1 && self.levels.is_empty() && fs::is_file(&path) => return None,
                        Err(error) => return Some(Err(error)),
                    },
                };
                // Keep owned observations rather than directory handles at each depth.
                self.levels.push(entries.into_iter());
            }
            match self.levels.last_mut()?.next() {
                Some(Ok(entry)) => {
                    if entry.is_dir() {
                        self.descend = Some((entry.path.clone(), entry.depth + 1));
                    }
                    return Some(Ok(entry));
                }
                Some(Err(error)) => return Some(Err(error)),
                None => {
                    self.levels.pop();
                }
            }
        }
    }

    pub fn skip_current_dir(&mut self) {
        if let Some((path, _)) = self.descend.take() {
            self.observed.retain(|directory, _| !directory.starts_with(&path));
        }
    }

    /// Temporarily lend already observed directories to audiobook classification.
    pub fn directory_inventory(&mut self, folder: &Path) -> io::Result<FolderInventory> {
        // Read before lending the map, so a failed listing cannot discard other observations.
        if !self.observed.contains_key(folder) {
            self.observed.insert(folder.to_owned(), fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?);
        }
        Ok(FolderInventory::from_directories(folder, std::mem::take(&mut self.observed)))
    }

    pub fn reuse_inventory(&mut self, inventory: FolderInventory) {
        self.observed.extend(inventory.into_directories());
    }
}

pub fn walk(root: impl AsRef<Path>) -> DirectoryWalk {
    DirectoryWalk { levels: Vec::new(), descend: Some((root.as_ref().to_owned(), 1)), observed: HashMap::new() }
}

/// Physical folder bytes from directory listings, excluding symlink targets.
pub fn directory_bytes(root: &Path) -> io::Result<u64> {
    let mut total = 0u64;
    let mut entries = walk(root);
    while let Some(entry) = entries.next() {
        let entry = entry?;
        if entry.is_file() && !entry.is_symlink() {
            total = total.checked_add(entry.length().ok_or_else(|| Error::other("file size is unavailable"))?).ok_or_else(|| Error::other("folder size overflow"))?;
        }
    }
    Ok(total)
}

pub fn read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    retry_transient(|| fs::read_to_string(path.as_ref()))
}
pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    fs::write(path, bytes)
}
pub fn open(path: impl AsRef<Path>) -> std::io::Result<File> {
    retry_transient(|| fs::open(path.as_ref()))
}

pub fn fingerprint(path: impl AsRef<Path>) -> std::io::Result<u64> {
    client_platform_native::file_fingerprint::file_fingerprint(path)
}

/// Revision of an existing reader without another document-provider open.
pub fn open_file_fingerprint(file: &File) -> io::Result<u64> {
    client_platform_native::file_fingerprint::open_file_fingerprint(file)
}

/// Discover and fingerprint a fresh folder revision with one directory inventory.
pub fn audiobook_fingerprint(folder: &Path) -> io::Result<u64> {
    let mut inventory = FolderInventory::read(folder)?;
    let tracks = inventory.tracks()?;
    audiobook_inventory_fingerprint(&mut inventory, &tracks)
}

/// Reuse directory observations within a single fingerprinting operation.
pub fn audiobook_inventory_fingerprint(inventory: &mut FolderInventory, tracks: &[audiobook_archive::SourceFile]) -> io::Result<u64> {
    let mut hasher = blake3::Hasher::new();
    for track in tracks {
        hasher.update(track.name.as_bytes());
        hasher.update(&fingerprint(&track.path)?.to_le_bytes());
    }
    let mapping = inventory.folder().join(audiobook_folder::PATH_MAPPING_FILE);
    if inventory.has_mapping() {
        hasher.update(audiobook_folder::PATH_MAPPING_FILE.as_bytes());
        hasher.update(&fingerprint(mapping)?.to_le_bytes());
    }
    if let Some(nfo) = inventory.nfo()? {
        hasher.update(nfo.name.as_bytes());
        hasher.update(&fingerprint(&nfo.path)?.to_le_bytes());
    }
    if let Some(cue) = inventory.cue()? {
        hasher.update(cue.name.as_bytes());
        hasher.update(&fingerprint(&cue.path)?.to_le_bytes());
    }
    if let Some(cover) = inventory.cover()? {
        hasher.update(cover.name.as_bytes());
        hasher.update(&fingerprint(&cover.path)?.to_le_bytes());
    }
    let [a, b, c, d, e, f, g, h, ..] = *hasher.finalize().as_bytes();
    Ok(u64::from_le_bytes([a, b, c, d, e, f, g, h]))
}

pub(crate) const COPY_PREFIX: &str = ".bokheim-import-copy-";

// Drop the lock before the temporary directory, including on Windows.
pub(crate) struct CopyStaging {
    pub(crate) path: PathBuf,
    _lease: File,
    _directory: temporary::TempDir,
}

pub(crate) fn staged_copy(source: &Path, directory: &Path, progress: &mut dyn FnMut(&Path, u64, u64)) -> io::Result<CopyStaging> {
    let directory = temporary::Builder::new().prefix(COPY_PREFIX).tempdir_in(directory)?;
    // The lock name becomes visible only after locking, so scanners cannot
    // mistake a newly created copy for an abandoned one.
    let lock = temporary::NamedTempFile::new_in(directory.path())?;
    FileExt::try_lock_exclusive(lock.as_file())?;
    let lease = lock.persist(directory.path().join("copy.lock")).map_err(|error| error.error)?;
    fs::create_dir(directory.path().join("contents"))?;
    let path = directory.path().join("contents").join(source.file_name().unwrap());
    let total = if fs::is_dir(source) { directory_bytes(source)? } else { fs::metadata(source)?.len() };
    let mut copied = 0;
    progress(source, copied, total);
    copy_entry_with_progress(source, &path, &mut |bytes| {
        copied += bytes;
        progress(source, copied, total);
    })?;
    Ok(CopyStaging { path, _lease: lease, _directory: directory })
}

/// Copy privately, then publish the complete entry without removing the source.
pub fn copy_into_directory(source: &Path, directory: &Path, occupied: &[String], progress: &mut dyn FnMut(&Path, u64, u64)) -> io::Result<PathBuf> {
    let (source, directory) = placement_paths(source, directory)?;
    if source.parent() == Some(directory.as_path()) {
        return Ok(source);
    }
    let staging = staged_copy(&source, &directory, progress)?;
    rename_into_directory(&staging.path, &directory, occupied)
}

/// A same-filesystem move only. Cross-filesystem copies are owned by ImportMove.
pub fn rename_into_directory(source: &Path, directory: &Path, occupied: &[String]) -> io::Result<PathBuf> {
    let (source, directory) = placement_paths(source, directory)?;
    if source.parent() == Some(directory.as_path()) {
        return Ok(source);
    }
    let name = source.file_name().and_then(OsStr::to_str).ok_or_else(|| Error::other("invalid file name"))?;
    let mut names = occupied.to_vec();
    names.extend(fs::read_dir(&directory)?.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned())).collect::<Result<Vec<_>, _>>()?);
    let candidates: Box<dyn Iterator<Item = String> + '_> =
        if fs::is_dir(&source) { Box::new(library_model::folder_name_candidates(name, names.iter().map(String::as_str))) } else { Box::new(library_model::file_name_candidates(name, names.iter().map(String::as_str))) };
    for name in candidates {
        let destination = directory.join(name);
        if fs::symlink_metadata(&destination).is_ok() {
            continue;
        }
        match rename_entry(&source, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!("numeric name suffix space is unbounded")
}

fn placement_paths(source: &Path, directory: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(Error::other("only regular files and folders can be added to a library"));
    }
    let source = fs::canonicalize(source)?;
    let directory = fs::canonicalize(directory)?;
    if directory.starts_with(&source) {
        return Err(Error::other("a folder cannot be placed inside itself"));
    }
    Ok((source, directory))
}

pub(crate) fn rename_entry(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "android")]
    {
        // Filename candidates and destination checks above handle conflicts.
        // Shared storage may reject RENAME_NOREPLACE, so use regular rename.
        if fs::is_document_path(source) || fs::is_document_path(destination) { fs::rename_noclobber(source, destination) } else { fs::rename(source, destination) }
    }
    #[cfg(not(target_os = "android"))]
    {
        client_platform_native::filesystem::rename_noclobber(source, destination)
    }
}

fn copy_entry_with_progress(source: &Path, destination: &Path, progress: &mut dyn FnMut(u64)) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_entry_with_progress(&entry.path(), &destination.join(entry.file_name()), progress)?;
        }
    } else if metadata.is_file() {
        let mut reported = 0;
        copy_file_with_progress(source, destination, &mut |copied, _| {
            progress(copied - reported);
            reported = copied;
        })?;
    } else {
        return Err(Error::other("cannot copy symbolic links or special files"));
    }
    Ok(())
}

/// Copy into private staging, flushing the complete file before publication.
/// Throttle observations so a fast disk cannot flood the presentation queue.
pub fn copy_file_with_progress(source: &Path, destination: &Path, progress: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
    let mut reader = fs::open(source)?;
    let metadata = reader.metadata()?;
    let total = metadata.len();
    let mut writer = fs::OpenOptions::new().write(true).create_new(true).open(destination)?;
    let mut copied = 0;
    let mut reported = Instant::now();
    progress(0, total);
    loop {
        let count = io::copy(&mut reader.by_ref().take(1024 * 1024), &mut writer)?;
        if count == 0 {
            break;
        }
        copied += count;
        if reported.elapsed() >= Duration::from_millis(100) {
            progress(copied, total);
            reported = Instant::now();
        }
    }
    if copied != total {
        return Err(Error::other("source size changed while copying"));
    }
    fs::set_permissions(destination, metadata.permissions())?;
    writer.sync_all()?;
    progress(copied, total);
    Ok(())
}

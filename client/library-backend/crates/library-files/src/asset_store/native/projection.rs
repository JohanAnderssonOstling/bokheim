pub(crate) use super::*;
use client_platform_native::filesystem::{parent_directory, sync_directory};
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
use fs::OpenOptions;
pub(crate) use library_model::DirId;
use std::collections::HashSet;
use std::io::ErrorKind;
/// Select book files for eviction, leaving unrelated files in audiobook folders.
/// Explicit eviction trusts the recorded paths without revalidating content.
fn book_eviction_files(path: &Path, stamp: Option<DirectoryEntryStamp>) -> Result<Vec<PathBuf>, AssetStoreError> {
    let Some(stamp) = stamp else { return Ok(Vec::new()) };
    if stamp.file || stamp.symlink {
        return Ok(vec![path.to_owned()]);
    }
    if !stamp.directory {
        return Ok(Vec::new());
    }
    let mut inventory = audiobook_folder::FolderInventory::read(path)?;
    let mut files = inventory.tracks()?.into_iter().map(|track| track.path).collect::<Vec<_>>();
    files.extend([inventory.nfo()?, inventory.cue()?, inventory.cover()?].into_iter().flatten().map(|sidecar| sidecar.path));
    let mapping = path.join(audiobook_folder::PATH_MAPPING_FILE);
    if inventory.has_mapping() {
        files.push(mapping);
    }
    Ok(files)
}

/// Inspect book entries outside the worker. Publication moves only these files
/// into locked copy staging; the existing recovery path can remove that staging.
pub struct PreparedBookRemoval {
    entries: Vec<(PathBuf, Vec<PathBuf>)>,
    inspected: Vec<(PathBuf, Option<DirectoryEntryStamp>)>,
    root: Arc<RwLock<()>>,
}

impl PreparedBookRemoval {
    pub(crate) fn inspect(handle: &Handle, paths: &[RelativeBookPath]) -> Result<Self, AssetStoreError> {
        let mut entries = Vec::new();
        let mut inspected = Vec::new();
        for relative in paths {
            let path = placement_path(handle, relative);
            if entries.iter().any(|(existing, _)| existing == &path) {
                continue;
            }
            let stamp = directory_entry_stamp(&path)?;
            inspected.push((path.clone(), stamp));
            let files = book_eviction_files(&path, stamp)?;
            for file in files.iter().filter(|file| **file != path) {
                inspected.push((file.clone(), directory_entry_stamp(file)?));
            }
            entries.push((path, files));
        }
        Ok(Self { entries, inspected, root: handle.root_access.clone() })
    }

    pub fn publish(self) -> Result<(), AssetStoreError> {
        for (path, stamp) in &self.inspected {
            if directory_entry_stamp(path)? != *stamp {
                return Err(AssetStoreError::other("book files changed after inspection; resume next batch"));
            }
        }
        for (path, files) in self.entries {
            if files.is_empty() {
                continue;
            }
            if files.first() == Some(&path) {
                discard_entry(&path, self.root.clone())?;
                continue;
            }
            discard_into(&path, self.root.clone(), |destination| {
                fs::create_dir(destination)?;
                let mut parents = HashSet::new();
                for (index, file) in files.into_iter().enumerate() {
                    rename_entry(&file, &destination.join(index.to_string()))?;
                    let parent = parent_directory(&file)?;
                    if parent != path {
                        parents.insert(parent.to_owned());
                    }
                }
                for parent in parents {
                    sync_directory(&parent)?;
                    let _ = fs::remove_dir(&parent);
                }
                sync_directory(&path)?;
                let _ = fs::remove_dir(&path);
                sync_directory(destination)?;
                sync_parent(destination)
            })?;
        }
        Ok(())
    }
}

// Inspect slow storage before acquiring SQLite's writer. Final book only
// checks the inspected entries' metadata, then performs the required writes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DirectoryEntryStamp {
    pub(crate) directory: bool,
    pub(crate) file: bool,
    pub(crate) symlink: bool,
    pub(crate) length: u64,
    pub(crate) modified: std::time::SystemTime,
}

pub(crate) fn directory_entry_stamp(path: &Path) -> Result<Option<DirectoryEntryStamp>, AssetStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(DirectoryEntryStamp { directory: metadata.is_dir(), file: metadata.is_file(), symlink: metadata.file_type().is_symlink(), length: metadata.len(), modified: metadata.modified()? })),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Select the name before the database records it, then complete the file
/// operation with the same observations. The callback owns all selected paths.
pub(crate) fn prepare_directory(
    handle: &Handle, id: DirId, relative: &str, projected: Option<&str>, name: &str, sibling_names: &[String], recreate_missing: bool,
) -> Result<(Option<String>, impl FnOnce() -> Result<bool, AssetStoreError> + 'static), AssetStoreError> {
    let mut destination = library_path(handle, relative);
    let mut inspected = Vec::new();
    let mut record = |path: &Path| -> Result<Option<DirectoryEntryStamp>, AssetStoreError> {
        let stamp = directory_entry_stamp(path)?;
        inspected.push((path.to_owned(), stamp));
        Ok(stamp)
    };
    let mut exists = record(&destination)?.is_some();
    let marker = destination.join(".biblos_uuid");
    let marker_exists = record(&marker)?.is_some();
    let owned = marker_exists && fs::read_to_string(&marker)?.trim() == id.to_string();
    let chosen = if exists && !owned {
        let occupied = fs::read_dir(parent_directory(&destination)?)?.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned())).collect::<Result<Vec<_>, _>>()?;
        let chosen = library_model::unique_folder_name(name, occupied.iter().chain(sibling_names).map(String::as_str));
        destination.set_file_name(&chosen);
        exists = record(&destination)?.is_some();
        if exists {
            return Err(AssetStoreError::other("folder destination changed during inspection"));
        }
        Some(chosen)
    } else {
        None
    };
    let missing_external = !recreate_missing && projected == Some(relative) && !exists && chosen.is_none();
    let source = if !exists && !missing_external {
        if let Some(old) = projected.filter(|old| *old != relative || chosen.is_some()) {
            let source = library_path(handle, old);
            if record(&source)?.is_some_and(|stamp| stamp.directory) {
                let marker = source.join(".biblos_uuid");
                record(&marker)?;
                if fs::read_to_string(&marker)?.trim() != id.to_string() {
                    return Err(AssetStoreError::other("folder identity changed before materialization"));
                }
                Some(source)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    Ok((chosen, move || {
        for (path, stamp) in &inspected {
            if directory_entry_stamp(path)? != *stamp {
                return Err(AssetStoreError::other("folder changed after inspection; resume next batch"));
            }
        }
        if missing_external {
            return Ok(false);
        }
        if let Some(source) = &source {
            crate::filesystem::rename_entry(source, &destination)?;
            sync_parent(source)?;
            sync_parent(&destination)?;
        } else if !exists {
            fs::create_dir(&destination)?;
            use std::io::Write as _;
            let mut file = OpenOptions::new().write(true).create_new(true).open(destination.join(".biblos_uuid"))?;
            file.write_all(id.to_string().as_bytes())?;
            file.sync_all()?;
            sync_parent(&destination.join(".biblos_uuid"))?;
            sync_parent(&destination)?;
        }
        Ok(true)
    }))
}

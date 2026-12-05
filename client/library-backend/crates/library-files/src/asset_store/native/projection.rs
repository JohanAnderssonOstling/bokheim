pub(crate) use super::*;
use client_platform_native::filesystem::parent_directory;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
use fs::OpenOptions;
pub(crate) use library_model::DirId;
use std::io::ErrorKind;
// Native asset-store projections. The shared model owns paths;
// these snapshots remember which physical paths this device has materialized.
pub(crate) fn readable_path(handle: &Handle, name: String) -> Result<Option<PathBuf>, AssetStoreError> {
    if !handle.enabled.load(Ordering::Acquire) {
        return Ok(None);
    }
    if name.starts_with("book/") {
        return Err(AssetStoreError::other("native books require explicit paths"));
    }
    let path = handle.assets_root.join(name);
    if fs::is_file(&path) {
        return Ok(Some(path));
    }
    Ok(None)
}

/// Select book files for eviction, leaving unrelated files in audiobook folders.
/// Explicit eviction trusts the recorded paths without revalidating content.
pub(crate) fn book_eviction_files(path: &Path) -> Result<Vec<PathBuf>, AssetStoreError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if metadata.is_file() || metadata.file_type().is_symlink() {
        return Ok(vec![path.to_owned()]);
    }
    if !metadata.is_dir() {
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

pub(crate) fn evict_book_files(handle: &Handle, relative_paths: &[RelativeBookPath]) -> Result<(), AssetStoreError> {
    if !root_available(handle) {
        return Err(AssetStoreError::other("library storage is unavailable"));
    }
    for relative in relative_paths {
        let path = placement_path(handle, relative);
        let files = book_eviction_files(&path)?;
        if files.is_empty() {
            continue;
        }
        let directory = fs::symlink_metadata(&path)?.is_dir();
        for file in files {
            fs::remove_file(&file)?;
            if directory {
                if let Some(parent) = file.parent().filter(|parent| *parent != path.as_path()) {
                    let _ = fs::remove_dir(parent);
                }
            }
        }
        if directory {
            let _ = fs::remove_dir(&path);
        }
        sync_parent(&path)?;
    }
    Ok(())
}

// Inspect slow storage before acquiring SQLite's writer. Final book only
// checks the inspected entries' metadata, then performs the required writes.
#[derive(PartialEq)]
pub(crate) struct DirectoryEntryStamp {
    pub(crate) directory: bool,
    pub(crate) symlink: bool,
    pub(crate) length: u64,
    pub(crate) modified: std::time::SystemTime,
}

pub(crate) fn directory_entry_stamp(path: &Path) -> Result<Option<DirectoryEntryStamp>, AssetStoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(DirectoryEntryStamp { directory: metadata.is_dir(), symlink: metadata.file_type().is_symlink(), length: metadata.len(), modified: metadata.modified()? })),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub struct PreparedDirectory {
    pub(crate) id: DirId,
    pub(crate) chosen: Option<String>,
    pub(crate) destination: PathBuf,
    pub(crate) source: Option<PathBuf>,
    pub(crate) inspected: Vec<(PathBuf, Option<DirectoryEntryStamp>)>,
    pub(crate) exists: bool,
    pub(crate) missing_external: bool,
}

impl PreparedDirectory {
    pub(crate) fn inspect(handle: &Handle, id: DirId, relative: &str, projected: Option<&str>, name: &str, sibling_names: &[String]) -> Result<Self, AssetStoreError> {
        let mut destination = library_path(handle, relative);
        let mut inspected = Vec::new();
        let mut record = |path: &Path| -> Result<bool, AssetStoreError> {
            let stamp = directory_entry_stamp(path)?;
            let exists = stamp.is_some();
            inspected.push((path.to_owned(), stamp));
            Ok(exists)
        };
        let mut exists = record(&destination)?;
        let marker = destination.join(".biblos_uuid");
        let marker_exists = record(&marker)?;
        let owned = marker_exists && fs::read_to_string(&marker)?.trim() == id.to_string();
        let chosen = if exists && !owned {
            let occupied = fs::read_dir(parent_directory(&destination)?)?.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned())).collect::<Result<Vec<_>, _>>()?;
            let chosen = library_model::unique_folder_name(name, occupied.iter().chain(sibling_names).map(String::as_str));
            destination.set_file_name(&chosen);
            exists = record(&destination)?;
            if exists {
                return Err(AssetStoreError::other("folder destination changed during inspection"));
            }
            Some(chosen)
        } else {
            None
        };
        let missing_external = projected == Some(relative) && !exists && chosen.is_none();
        let source = if !exists && !missing_external {
            if let Some(old) = projected.filter(|old| *old != relative || chosen.is_some()) {
                let source = library_path(handle, old);
                let source_exists = record(&source)?;
                if source_exists && fs::is_dir(&source) {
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
        Ok(Self { id, chosen, destination, source, inspected, exists, missing_external })
    }
}

impl PreparedDirectory {
    pub fn renamed_to(&self) -> Option<&str> {
        self.chosen.as_deref()
    }

    /// Interactive commands have already chosen a database name. Never create
    /// a differently named folder and then reject its logical commit.
    pub fn publish_exact(self) -> Result<(), AssetStoreError> {
        if self.chosen.is_some() {
            return Err(AssetStoreError::other("destination folder is occupied; please try again"));
        }
        self.publish().map(|_| ())
    }

    /// Return whether the folder is physically materialized. External changes
    /// since inspection abort publication so the next batch can inspect again.
    pub fn publish(self) -> Result<bool, AssetStoreError> {
        for (path, stamp) in &self.inspected {
            if directory_entry_stamp(path)? != *stamp {
                return Err(AssetStoreError::other("folder changed after inspection; resume next batch"));
            }
        }
        if self.missing_external {
            return Ok(false);
        }
        if let Some(source) = &self.source {
            crate::filesystem::rename_entry(source, &self.destination)?;
            sync_parent(source)?;
            sync_parent(&self.destination)?;
        } else if !self.exists {
            fs::create_dir(&self.destination)?;
            sync_parent(&self.destination)?;
            use std::io::Write as _;
            let mut file = OpenOptions::new().write(true).create_new(true).open(self.destination.join(".biblos_uuid"))?;
            file.write_all(self.id.to_string().as_bytes())?;
            file.sync_all()?;
        }
        Ok(true)
    }
}

/// Create a new folder before its database record. Never replace an existing
/// path; even an empty unregistered folder belongs to the user.
pub(crate) fn create_directory(handle: &Handle, relative: &str, id: DirId) -> Result<String, AssetStoreError> {
    use std::io::Write;
    let requested = library_path(handle, relative);
    let parent = requested.parent().ok_or_else(|| AssetStoreError::other("folder has no parent"))?;
    let name = requested.file_name().and_then(|name| name.to_str()).ok_or_else(|| AssetStoreError::other("invalid folder name"))?;
    let occupied = fs::read_dir(parent)?.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned())).collect::<Result<Vec<_>, _>>()?;
    for chosen in library_model::folder_name_candidates(name, occupied.iter().map(String::as_str)) {
        let destination = parent.join(&chosen);
        match fs::create_dir(&destination) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                continue;
            }
            result => result?,
        }
        // If marker creation fails, leave the directory for discovery rather
        // than risk removing contents created concurrently by another process.
        let mut marker = OpenOptions::new().write(true).create_new(true).open(destination.join(".biblos_uuid"))?;
        marker.write_all(id.to_string().as_bytes())?;
        if handle.import_batch.is_some() {
            sync_import_file(handle, &destination.join(".biblos_uuid"))?;
        } else {
            marker.sync_all()?;
            sync_parent(&destination.join(".biblos_uuid"))?;
            sync_parent(&destination)?;
        }
        return Ok(chosen);
    }
    unreachable!("numeric name suffix space is unbounded")
}

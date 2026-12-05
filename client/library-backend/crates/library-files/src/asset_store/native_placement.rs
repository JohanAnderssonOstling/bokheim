//! Concrete native placement operations; inputs are selected by the caller.

use super::native::{VerifiedPath, content_matches};
use super::{AssetStore, AssetStoreError, PublishedStagedBook, StagedBook, imp};
use client_platform_native::filesystem::{parent_directory, sync_directory};
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::temporary;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::walk;
use content_address::{BookId, ContentHash};
use library_model::{DirId, RelativeBookPath, folder_name_candidates, portable_name_key};
use std::collections::VecDeque;
use std::io::{ErrorKind, Write as _};
use std::path::Path;

/// Verified download bytes ready for a short publication. Keep this value until
/// after releasing the library gate so abandoned audiobook trees are removed
/// on the blocking executor.
pub struct PreparedDownload {
    physical_size_bytes: u64,
    book_id: BookId,
    checksum: ContentHash,
    requested_name: String,
    relative: RelativeBookPath,
    output: DownloadOutput,
}

enum DownloadOutput {
    Existing(imp::VerifiedPath),
    File(Option<imp::PreparedFile>),
    Audiobook { folder: temporary::TempDir, fingerprint: u64 },
}

impl StagedBook {
    /// Inspect collisions, extract audiobook tracks, verify their identity and
    /// flush their bytes before acquiring the library gate.
    pub fn prepare_download(self, store: &AssetStore, relative: &RelativeBookPath, occupied: &[String], audiobook: bool, track_titles: &[(String, String)]) -> Result<PreparedDownload, AssetStoreError> {
        if !store.root_available() {
            return Err(folder_unavailable());
        }
        let requested_name = relative.file_name().to_owned();
        let names = occupied.iter().map(String::as_str).chain(std::iter::once(requested_name.as_str()));
        let mut alternatives: Box<dyn Iterator<Item = String> + '_> = if audiobook { Box::new(folder_name_candidates(&requested_name, names)) } else { Box::new(library_model::file_name_candidates(&requested_name, names)) };
        let mut relative = relative.clone();
        let existing = loop {
            let destination = imp::placement_path(&store.0, &relative);
            match fs::symlink_metadata(&destination) {
                Ok(metadata) => {
                    if !metadata.file_type().is_symlink() && (if audiobook { metadata.is_dir() } else { metadata.is_file() }) {
                        if let Some(verified) = imp::VerifiedPath::matching_revision(destination, self.byte_checksum)? {
                            break Some(verified);
                        }
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => break None,
                Err(error) => return Err(error.into()),
            }
            let chosen = alternatives.next().ok_or_else(|| AssetStoreError::other("no collision-free file name remains"))?;
            relative = relative.with_file_name(&chosen)?;
        };
        drop(alternatives);
        let StagedBook { temporary_path, book_id, byte_checksum, size_bytes, .. } = self;
        let mut physical_size_bytes = size_bytes;
        let output = if let Some(existing) = existing {
            physical_size_bytes = if existing.directory { crate::filesystem::directory_bytes(&existing.path)? } else { existing.length };
            DownloadOutput::Existing(existing)
        } else if audiobook {
            let destination = imp::placement_path(&store.0, &relative);
            let folder = temporary::Builder::new().prefix(".bokheim-audio-").tempdir_in(parent_directory(&destination)?)?;
            audiobook_folder::extract_download(fs::open(&temporary_path)?, folder.path(), track_titles)?;
            if ContentHash::from(audiobook_folder::folder_hash(folder.path())?) != byte_checksum {
                return Err(AssetStoreError::other("downloaded audiobook cannot be reconstructed with its original content identity"));
            }
            let fingerprint = crate::filesystem::audiobook_fingerprint(folder.path())?;
            physical_size_bytes = 0;
            for entry in walk::WalkDir::new(folder.path()).contents_first(true) {
                let entry = entry.map_err(AssetStoreError::other)?;
                if entry.file_type().is_file() {
                    physical_size_bytes = physical_size_bytes.checked_add(entry.metadata().map_err(AssetStoreError::other)?.len()).ok_or_else(|| AssetStoreError::other("audiobook size overflow"))?;
                    fs::OpenOptions::new().read(true).write(true).open(entry.path())?.sync_all()?;
                } else if entry.file_type().is_dir() {
                    sync_directory(entry.path())?;
                }
            }
            DownloadOutput::Audiobook { folder, fingerprint }
        } else {
            DownloadOutput::File(Some(imp::PreparedFile::prepare(temporary_path, imp::placement_path(&store.0, &relative), &book_id, Some(byte_checksum), &store.0.assets_root)?))
        };
        Ok(PreparedDownload { physical_size_bytes, book_id, checksum: byte_checksum, requested_name, relative, output })
    }
}

impl PreparedDownload {
    /// The caller rechecks the book snapshot under the gate and supplies the
    /// current occupied names. Publication performs no content hashing/copying.
    pub fn publish(&mut self, store: &AssetStore, occupied: &[String]) -> Result<PublishedStagedBook, AssetStoreError> {
        if !store.root_available() {
            return Err(folder_unavailable());
        }
        let name = self.relative.file_name().to_owned();
        let key = portable_name_key(&name);
        if name != self.requested_name && occupied.iter().any(|other| portable_name_key(other) == key) {
            return Err(AssetStoreError::other("download destination name changed; retry"));
        }
        if let DownloadOutput::Existing(existing) = &self.output {
            existing.check_metadata()?;
        }
        imp::remember_local_checksum(&store.0, &self.book_id, self.checksum)?;
        let destination = imp::placement_path(&store.0, &self.relative);
        let (published, fingerprint) = match &mut self.output {
            DownloadOutput::Existing(_) => (false, None),
            DownloadOutput::File(file) => {
                file.take().expect("unpublished download").publish()?;
                (true, super::published_fingerprint(&destination)?)
            }
            DownloadOutput::Audiobook { folder, fingerprint } => {
                crate::filesystem::rename_entry(folder.path(), &destination)?;
                (true, Some(*fingerprint))
            }
        };
        imp::sync_import_file(&store.0, &destination)?;
        Ok(PublishedStagedBook { physical_size_bytes: Some(self.physical_size_bytes), name, relative_path: self.relative.to_string(), published, fingerprint })
    }
}

fn folder_unavailable() -> AssetStoreError {
    AssetStoreError::other(operation_failure::Failure::LibraryFolderUnavailable)
}

pub struct PreparedPlacement(imp::PreparedPlacement);

impl PreparedPlacement {
    /// Account while preparing file work, outside the library gate.
    pub fn physical_size_bytes(&self) -> Result<Option<u64>, AssetStoreError> {
        let bytes = match &self.0 {
            imp::PreparedPlacement::Absent | imp::PreparedPlacement::Removed(_) => return Ok(None),
            imp::PreparedPlacement::Existing(file) | imp::PreparedPlacement::Renamed { source: file, .. } => {
                if file.directory {
                    crate::filesystem::directory_bytes(&file.path)?
                } else {
                    file.length
                }
            }
            imp::PreparedPlacement::Copied(file) => file.physical_size_bytes()?,
            imp::PreparedPlacement::CopiedFolder { output, .. } => crate::filesystem::directory_bytes(output.path())?,
        };
        Ok(Some(bytes))
    }

    pub fn renames_source(&self) -> bool {
        matches!(self.0, imp::PreparedPlacement::Renamed { .. })
    }
    /// Retain unattempted files for cleanup after releasing the publication gate.
    pub fn publish_all(files: &mut VecDeque<Self>) -> Result<(), AssetStoreError> {
        while let Some(file) = files.pop_front() {
            file.publish_short()?;
        }
        Ok(())
    }

    /// Transactional publication must never fall back to a slow copy.
    pub fn publish_short(self) -> Result<(), AssetStoreError> {
        self.0.publish_short()
    }
}

pub use super::native::projection::PreparedDirectory;

impl AssetStore {
    pub fn create_directory(&self, relative: &str, id: DirId) -> Result<String, AssetStoreError> {
        imp::create_directory(&self.0, relative, id)
    }

    /// Remove the physical tree after its registered book files are reconciled.
    pub fn purge_directory(&self, id: DirId, relative: &str) -> Result<(), AssetStoreError> {
        if id == library_model::ROOT_DIR_ID || !self.root_available() {
            return Err(AssetStoreError::other("purge requires an available non-root library folder"));
        }
        let path = crate::library_move::checked_path(&self.0.library_root, Path::new(relative.trim_start_matches('/')))?;
        if !fs::try_exists(&path)? {
            return Ok(());
        }
        if self.import_directory_id(relative)? != Some(id) {
            return Err(AssetStoreError::other("folder identity changed before purge"));
        }
        fs::remove_dir_all(&path)?;
        imp::sync_parent(&path)
    }

    /// A valid marker identifies a managed folder left by an interrupted import.
    /// Symlinks and unmarked foreign folders are never recovery candidates.
    pub fn import_directory_id(&self, relative: &str) -> Result<Option<DirId>, AssetStoreError> {
        let directory = imp::library_path(&self.0, relative);
        for path in [&directory, &directory.join(".biblos_uuid")] {
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_symlink() => return Ok(None),
                Ok(metadata) if path == &directory && !metadata.is_dir() => return Ok(None),
                Ok(metadata) if path != &directory && (!metadata.is_file() || metadata.len() > 80) => return Ok(None),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        }
        match fs::read_to_string(directory.join(".biblos_uuid")) {
            Ok(marker) => Ok(DirId::parse_str(marker.trim()).ok()),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn retain_import_directory(&self, relative: &str, id: DirId) -> Result<(), AssetStoreError> {
        if self.import_directory_id(relative)? != Some(id) {
            return Err(AssetStoreError::other("import folder identity changed during recovery"));
        }
        imp::sync_import_file(&self.0, &imp::library_path(&self.0, relative).join(".biblos_uuid"))
    }

    /// Include numbered destinations so retry also recovers a batch created
    /// beside a preexisting foreign folder with the requested name.
    pub fn import_directory_candidates(&self, relative: &str) -> Result<Vec<(String, DirId)>, AssetStoreError> {
        let path = imp::library_path(&self.0, relative);
        let parent = path.parent().ok_or_else(|| AssetStoreError::other("folder has no parent"))?;
        let name = path.file_name().and_then(|name| name.to_str()).ok_or_else(|| AssetStoreError::other("invalid folder name"))?;
        let occupied = fs::read_dir(parent)?.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned())).collect::<Result<std::collections::HashSet<_>, _>>()?;
        let prefix = relative.rsplit_once('/').map(|(parent, _)| parent);
        let mut candidates = Vec::new();
        for name in folder_name_candidates(name, std::iter::empty()).take(occupied.len() + 1).filter(|name| occupied.contains(name)) {
            let path = prefix.map_or_else(|| name.clone(), |parent| format!("{parent}/{name}"));
            if let Some(id) = self.import_directory_id(&path)? {
                candidates.push((name, id));
            }
        }
        Ok(candidates)
    }

    pub fn root_available(&self) -> bool {
        imp::root_available(&self.0)
    }

    /// Notify once when access detects a missing or replaced storage root.
    /// A recovered store installs a new callback for its own storage identity.
    pub fn on_root_unavailable(&self, callback: impl FnOnce() + Send + 'static) {
        *self.0.root_failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(callback));
    }

    pub fn placement_conflicts(&self, hash: &BookId, relative: &RelativeBookPath) -> Result<bool, AssetStoreError> {
        imp::placement_conflicts(&self.0, hash, relative)
    }

    /// Verify a retained copy now and keep its revision for short validation
    /// immediately before another placement is removed.
    pub fn prepare_retained_placement(&self, hash: &BookId, paths: &[RelativeBookPath]) -> Result<Option<PreparedPlacement>, AssetStoreError> {
        Ok(self.verified_placement(hash, paths)?.map(|(_, file)| PreparedPlacement(imp::PreparedPlacement::Existing(file))))
    }

    /// Select a source once, retaining its verified revision for publication.
    fn verified_placement<'a>(&self, hash: &BookId, paths: &'a [RelativeBookPath]) -> Result<Option<(&'a RelativeBookPath, VerifiedPath)>, AssetStoreError> {
        for relative in paths {
            let path = imp::placement_path(&self.0, relative);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if !metadata.file_type().is_symlink() && (metadata.is_file() || metadata.is_dir()) => {
                    if let Some(verified) = VerifiedPath::matching(path, hash, &self.0.assets_root)? {
                        return Ok(Some((relative, verified)));
                    }
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    pub fn prepare_removal(&self, hash: &BookId, relative: &RelativeBookPath) -> Result<PreparedPlacement, AssetStoreError> {
        imp::prepare_removal(&self.0, hash, relative).map(PreparedPlacement)
    }

    pub fn prepare_placement<'a>(&self, hash: &BookId, relative: &RelativeBookPath, source_paths: &[RelativeBookPath], movable_sources: impl IntoIterator<Item = &'a RelativeBookPath>) -> Result<Option<PreparedPlacement>, AssetStoreError> {
        let destination = imp::placement_path(&self.0, relative);
        if fs::exists(&destination) {
            return Ok(Some(PreparedPlacement(imp::PreparedPlacement::Existing(VerifiedPath::new(destination, hash, &self.0.assets_root)?))));
        }
        let Some((source_relative, source)) = self.verified_placement(hash, source_paths)? else { return Ok(None) };
        if !parent_directory(&destination)?.is_dir() {
            return Err(folder_unavailable());
        }
        // Only a source with a queued removal job for this path is safe to move.
        if movable_sources.into_iter().any(|movable| movable == source_relative) {
            return Ok(Some(PreparedPlacement(imp::PreparedPlacement::Renamed { source, destination })));
        }
        let source = source.path;
        if fs::is_dir(&source) {
            let output = temporary::Builder::new().prefix(".bokheim-copy-").tempdir_in(parent_directory(&destination)?)?;
            let copy_member = |path: &Path| -> Result<(), AssetStoreError> {
                let local = path.strip_prefix(&source).map_err(AssetStoreError::other)?;
                let target = output.path().join(local);
                fs::create_dir_all(parent_directory(&target)?)?;
                fs::copy(path, target)?;
                Ok(())
            };
            let mut inventory = audiobook_folder::FolderInventory::read(&source)?;
            for track in inventory.tracks()? {
                copy_member(&track.path)?;
            }
            for sidecar in [inventory.nfo()?, inventory.cue()?, inventory.cover()?].into_iter().flatten() {
                copy_member(&sidecar.path)?;
            }
            audiobook_folder::copy_path_mapping(&source, output.path())?;
            if !content_matches(output.path(), hash, &self.0.assets_root)? {
                return Err(AssetStoreError::other("audiobook changed during copy"));
            }
            return Ok(Some(PreparedPlacement(imp::PreparedPlacement::CopiedFolder { output, destination })));
        }
        let mut output = temporary::Builder::new().prefix(".bokheim-copy-").tempfile_in(parent_directory(&destination)?)?;
        let mut input = fs::open(source)?;
        std::io::copy(&mut input, &mut output)?;
        output.flush()?;
        output.as_file().sync_all()?;
        // Verify the staged bytes too: an external editor can change the source
        // between source discovery and copying it.
        if !content_matches(output.path(), hash, &self.0.assets_root)? {
            return Err(AssetStoreError::other("book changed during copy"));
        }
        let file = imp::PreparedFile::prepare(output.into_temp_path(), destination, hash, None, &self.0.assets_root)?;
        Ok(Some(PreparedPlacement(imp::PreparedPlacement::Copied(file))))
    }

    pub fn inspect_directory(&self, id: DirId, relative: &str, projected: Option<&str>, name: &str, siblings: &[String]) -> Result<PreparedDirectory, AssetStoreError> {
        PreparedDirectory::inspect(&self.0, id, relative, projected, name, siblings)
    }

    /// Move a managed directory aside, or recover an interrupted staging move.
    pub fn stage_directory(&self, id: DirId, old: &str, desired: Option<&str>) -> Result<Option<String>, AssetStoreError> {
        use super::native::projection::directory_entry_stamp;
        use super::native::{library_path, sync_parent};
        let handle = &self.0;
        let staged = format!("/.biblos-move-{id}");
        if old == staged {
            return Ok(None);
        }
        let source = library_path(handle, old);
        let destination = library_path(handle, &staged);
        let source_exists = directory_entry_stamp(&source)?.is_some();
        let destination_exists = directory_entry_stamp(&destination)?.is_some();
        let owned = |path: &Path| -> Result<bool, AssetStoreError> {
            let metadata = fs::symlink_metadata(path)?;
            Ok(metadata.is_dir() && !metadata.file_type().is_symlink() && fs::read_to_string(path.join(".biblos_uuid"))?.trim() == id.to_string())
        };
        if destination_exists {
            if source_exists || !owned(&destination)? {
                return Err(AssetStoreError::other("directory staging destination is occupied"));
            }
        } else if desired.is_none_or(|desired| old == desired) {
            return Ok(None);
        } else if source_exists {
            if !owned(&source)? {
                return Err(AssetStoreError::other("folder identity changed before staging"));
            }
            fs::rename(&source, &destination)?;
            sync_parent(&source)?;
            sync_parent(&destination)?;
        } else {
            return Ok(None);
        }
        Ok(Some(staged))
    }
}

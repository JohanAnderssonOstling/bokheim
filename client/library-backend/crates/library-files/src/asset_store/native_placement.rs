//! Concrete native placement operations; inputs are selected by the caller.

use super::native::{content_matches, VerifiedPath};
use super::{imp, AssetStore, AssetStoreError, PublishedStagedBook, StagedBook};
use crate::filesystem::resolve_destination;
use client_platform_native::filesystem::{parent_directory, sync_directory};
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::temporary;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::walk;
use content_address::{ContentHash, HashingReader};
use library_model::{folder_name_candidates, portable_name_key, BookContent, DirId, RelativeBookPath};
use std::io::{ErrorKind, Write as _};
use std::path::Path;

/// Verified download bytes ready for a short publication. Keep this value until
/// after releasing the library gate so abandoned audiobook trees are removed
/// on the blocking executor.
pub struct PreparedBook {
    physical_size_bytes: u64,
    requested_name: String,
    relative: RelativeBookPath,
    output: imp::PreparedPlacement,
    fingerprint: Option<u64>,
}

impl StagedBook {
    /// Inspect collisions, extract audiobook tracks, verify their identity and
    /// flush their bytes before acquiring the library gate.
    pub fn prepare_publication(self, store: &AssetStore, relative: &RelativeBookPath, occupied: &[String], audiobook: bool, track_titles: &[(String, String)]) -> Result<PreparedBook, AssetStoreError> {
        if !store.root_available() {
            return Err(folder_unavailable());
        }
        let requested_name = relative.file_name().to_owned();
        let content = BookContent { checksums: vec![self.byte_checksum], recordings: Vec::new() };
        let (relative, existing) = store.prepare_destination(&content, relative, occupied, Some(audiobook))?;
        let StagedBook { temporary_path, byte_checksum, revision, .. } = self;
        if let Some(existing) = existing {
            return PreparedBook::from_placement(relative, requested_name, imp::PreparedPlacement::Existing(existing));
        }
        let output = if audiobook {
            let destination = imp::placement_path(&store.0, &relative);
            let folder = temporary::Builder::new().prefix(".bokheim-audio-").tempdir_in(parent_directory(&destination)?)?;
            audiobook_folder::extract_download(fs::open(&temporary_path)?, folder.path(), track_titles)?;
            if ContentHash::from(audiobook_folder::folder_hash(folder.path())?) != byte_checksum {
                return Err(AssetStoreError::other("downloaded audiobook cannot be reconstructed with its original content identity"));
            }
            let root = store.0.root_access.clone().try_read_owned().map_err(|_| AssetStoreError::other("library folder is closing"))?;
            imp::PreparedPlacement::CopiedFolder { output: folder, _root: root }
        } else {
            imp::PreparedPlacement::Copied { temporary: temporary_path, revision }
        };
        PreparedBook::from_placement(relative, requested_name, output)
    }
}

impl PreparedBook {
    /// The caller rechecks the book snapshot under the gate and supplies the
    /// current occupied names. Publication performs no content hashing/copying.
    pub fn publish(&mut self, store: &AssetStore, occupied: &[String]) -> Result<PublishedStagedBook, AssetStoreError> {
        if !store.root_available() {
            return Err(folder_unavailable());
        }
        let existing = matches!(self.output, imp::PreparedPlacement::Existing(_));
        let current = self.relative.file_name().to_owned();
        if existing && occupied.iter().any(|other| portable_name_key(other) == portable_name_key(&current)) {
            return Err(AssetStoreError::other("existing file membership changed during preparation; retry"));
        }
        let requested = self.requested_name.clone();
        let directory = matches!(self.output, imp::PreparedPlacement::CopiedFolder { .. });
        let (name, destination) = resolve_destination(&requested, &current, directory, occupied, |name| {
            self.relative = self.relative.with_file_name(name)?;
            let destination = imp::placement_path(&store.0, &self.relative);
            self.output.publish_at(&destination)?;
            Ok(Some(destination))
        })?;
        let fingerprint = if matches!(self.output, imp::PreparedPlacement::Copied { .. }) { super::published_fingerprint(&destination)? } else { self.fingerprint };
        Ok(PublishedStagedBook { physical_size_bytes: Some(self.physical_size_bytes), name, relative_path: self.relative.to_string(), published: !existing, fingerprint })
    }
}

fn folder_unavailable() -> AssetStoreError {
    AssetStoreError::other(operation_failure::Failure::LibraryFolderUnavailable)
}

impl PreparedBook {
    fn from_placement(relative: RelativeBookPath, requested_name: String, output: imp::PreparedPlacement) -> Result<Self, AssetStoreError> {
        let (physical_size_bytes, fingerprint) = match &output {
            imp::PreparedPlacement::Existing(file) | imp::PreparedPlacement::Renamed { source: file, .. } => (if file.directory { crate::filesystem::directory_bytes(&file.path)? } else { file.length }, None),
            imp::PreparedPlacement::Copied { temporary, .. } => {
                let file = fs::OpenOptions::new().read(true).write(true).open(temporary)?;
                file.sync_all()?;
                (file.metadata()?.len(), None)
            }
            imp::PreparedPlacement::CopiedFolder { output, .. } => {
                let mut size = 0_u64;
                for entry in walk::WalkDir::new(output.path()).contents_first(true) {
                    let entry = entry.map_err(AssetStoreError::other)?;
                    if entry.file_type().is_file() {
                        size = size.checked_add(entry.metadata().map_err(AssetStoreError::other)?.len()).ok_or_else(|| AssetStoreError::other("audiobook size overflow"))?;
                        fs::OpenOptions::new().read(true).write(cfg!(windows)).open(entry.path())?.sync_all()?;
                    } else if entry.file_type().is_dir() {
                        sync_directory(entry.path())?;
                    }
                }
                (size, Some(crate::filesystem::audiobook_fingerprint(output.path())?))
            }
        };
        Ok(Self { physical_size_bytes, requested_name, relative, output, fingerprint })
    }

    pub fn relative_path(&self) -> &RelativeBookPath {
        &self.relative
    }
}

pub use super::native::PreparedRemoval;

pub use super::native::projection::PreparedBookRemoval;

impl AssetStore {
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
        imp::discard_entry(&path, self.0.root_access.clone())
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
                Err(error) => return Err(error),
            }
        }
        match fs::read_to_string(directory.join(".biblos_uuid")) {
            Ok(marker) => Ok(DirId::parse_str(marker.trim()).ok()),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => Ok(None),
            Err(error) => Err(error),
        }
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
                // An interrupted creator may not have flushed the marker yet.
                // Make this observed location durable before recording it.
                let directory = imp::library_path(&self.0, &path);
                let marker = directory.join(".biblos_uuid");
                fs::OpenOptions::new().read(true).write(true).open(&marker)?.sync_all()?;
                imp::sync_parent(&marker)?;
                imp::sync_parent(&directory)?;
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

    /// Select a source once, retaining its verified revision for publication.
    fn verified_placement<'a>(&self, content: &BookContent, paths: &'a [RelativeBookPath]) -> Result<Option<(&'a RelativeBookPath, VerifiedPath)>, AssetStoreError> {
        for relative in paths {
            let path = imp::placement_path(&self.0, relative);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if !metadata.file_type().is_symlink() && (metadata.is_file() || metadata.is_dir()) => {
                    if let Some(verified) = VerifiedPath::matching(path, content, metadata)? {
                        return Ok(Some((relative, verified)));
                    }
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    pub fn prepare_book_removal(&self, paths: &[RelativeBookPath]) -> Result<PreparedBookRemoval, AssetStoreError> {
        if !self.root_available() {
            return Err(folder_unavailable());
        }
        PreparedBookRemoval::inspect(&self.0, paths)
    }

    pub fn prepare_removal(&self, content: &BookContent, relative: &RelativeBookPath) -> Result<PreparedRemoval, AssetStoreError> {
        imp::prepare_removal(&self.0, content, relative)
    }

    fn prepare_destination(&self, content: &BookContent, requested: &RelativeBookPath, occupied: &[String], directory: Option<bool>) -> Result<(RelativeBookPath, Option<VerifiedPath>), AssetStoreError> {
        let (name, existing) = resolve_destination(requested.file_name(), requested.file_name(), directory == Some(true), occupied, |name| {
            let relative = requested.with_file_name(name)?;
            let destination = imp::placement_path(&self.0, &relative);
            match fs::symlink_metadata(&destination) {
                Ok(metadata) if !metadata.file_type().is_symlink() && (metadata.is_file() || metadata.is_dir()) && directory.is_none_or(|directory| metadata.is_dir() == directory) => {
                    VerifiedPath::matching(destination, content, metadata).map(|existing| existing.map(Some))
                }
                Ok(_) => Ok(None),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(Some(None)),
                Err(error) => Err(error),
            }
        })?;
        Ok((requested.with_file_name(&name)?, existing))
    }

    pub fn prepare_placement<'a>(
        &self, content: &BookContent, relative: &RelativeBookPath, occupied: &[String], source_paths: &[RelativeBookPath], movable_sources: impl IntoIterator<Item = &'a RelativeBookPath>,
    ) -> Result<Option<PreparedBook>, AssetStoreError> {
        let name = relative.file_name();
        let requested = if name == "Untitled" { source_paths.first().map(|source| source.file_name()).unwrap_or(name) } else { name };
        let (relative, existing) = self.prepare_destination(content, &relative.with_file_name(requested)?, occupied, None)?;
        if let Some(existing) = existing {
            return PreparedBook::from_placement(relative, requested.to_owned(), imp::PreparedPlacement::Existing(existing)).map(Some);
        }
        let destination = imp::placement_path(&self.0, &relative);
        let Some((source_relative, source)) = self.verified_placement(content, source_paths)? else { return Ok(None) };
        if !parent_directory(&destination)?.is_dir() {
            return Err(folder_unavailable());
        }
        // Only a source with a queued removal job for this path is safe to move.
        if movable_sources.into_iter().any(|movable| movable == source_relative) {
            return PreparedBook::from_placement(relative, requested.to_owned(), imp::PreparedPlacement::Renamed { source }).map(Some);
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
            if !content_matches(output.path(), content)? {
                return Err(AssetStoreError::other("audiobook changed during copy"));
            }
            let root = self.0.root_access.clone().try_read_owned().map_err(|_| folder_unavailable())?;
            return PreparedBook::from_placement(relative, requested.to_owned(), imp::PreparedPlacement::CopiedFolder { output, _root: root }).map(Some);
        }
        let mut output = temporary::Builder::new().prefix(".bokheim-copy-").tempfile_in(parent_directory(&destination)?)?;
        let mut input = HashingReader::new(fs::open(source)?);
        std::io::copy(&mut input, &mut output)?;
        output.flush()?;
        // Hash the copied bytes once, while reading the source.
        if !content.checksums.contains(&input.checksum()) {
            return Err(AssetStoreError::other("book changed during copy"));
        }
        let revision = crate::filesystem::fingerprint(output.path())?;
        PreparedBook::from_placement(relative, requested.to_owned(), imp::PreparedPlacement::Copied { temporary: output.into_temp_path(), revision }).map(Some)
    }

    pub fn prepare_directory(
        &self, id: DirId, relative: &str, projected: Option<&str>, name: &str, siblings: &[String], recreate_missing: bool,
    ) -> Result<(Option<String>, impl FnOnce() -> Result<bool, AssetStoreError> + 'static), AssetStoreError> {
        imp::projection::prepare_directory(&self.0, id, relative, projected, name, siblings, recreate_missing)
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

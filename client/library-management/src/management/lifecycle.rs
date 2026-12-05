use super::{LibraryFolderError, LibraryFolderStep, LibraryService};
use crate::{LibraryId, ManagementError};
use client_platform_runtime::filesystem as fs;
use library_registry::LibraryEntry;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn check_library_folder(path: &Path) -> Result<PathBuf, (LibraryFolderStep, ManagementError)> {
    let access_error = |error: std::io::Error| {
        let error =
            if error.kind() == ErrorKind::NotFound { ManagementError::from(operation_failure::OperationError::classified(operation_failure::Failure::LibraryFolderUnavailable, error.to_string())) } else { ManagementError::from(error) };
        (LibraryFolderStep::CheckFolder, error)
    };
    let metadata = fs::metadata(path).map_err(access_error)?;
    if !metadata.is_dir() {
        return Err((LibraryFolderStep::NotAFolder, ManagementError::from("selected path is not a directory")));
    }
    // is_dir() hides access errors. Opening the listing keeps permission and
    // unavailable-drive failures distinct without modifying the user's files.
    let _ = fs::read_dir(path).map_err(access_error)?;
    fs::canonicalize(path).map_err(access_error)
}

impl LibraryService {
    /// Registers folders selected by a native frontend.
    ///
    /// Return opened entries directly, including folders already registered.
    pub async fn create_libraries_from_paths_with_asset_storage(self: &Arc<Self>, paths: Vec<PathBuf>, asset_storage_enabled: bool) -> Result<(Vec<LibraryEntry>, Vec<LibraryFolderError>), ManagementError> {
        let mut known_paths = self.list().await?.into_iter().map(|entry| (PathBuf::from(entry.storage_locator()), *entry.library_id())).collect::<HashMap<_, _>>();
        let mut created = Vec::<LibraryEntry>::new();
        let mut errors = Vec::new();
        for path in paths {
            let display_path = fs::display_path(&path.to_string_lossy());
            let failure = |step, error: ManagementError| LibraryFolderError {
                folder_name: Some(library_name_for_folder(&path)),
                step,
                error: {
                    log::warn!("{display_path}: {error}");
                    error.into()
                },
            };
            let canonical_path = match check_library_folder(&path) {
                Ok(path) => path,
                Err((step, error)) => {
                    errors.push(failure(step, error));
                    continue;
                }
            };
            if let Some(id) = known_paths.get(&canonical_path) {
                // A prior attempt may have saved the registry entry but failed
                // to open its local data. Adding it again must retry that open.
                let opened = async {
                    self.open(id).await?;
                    self.send_library_list_changed();
                    self.entry(id).await
                }
                .await;
                match opened {
                    Ok(entry) => {
                        if !created.iter().any(|entry| entry.library_id() == id) {
                            created.push(entry);
                        }
                    }
                    Err(error) => errors.push(failure(LibraryFolderStep::OpenLibrary, error)),
                }
                continue;
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Err(error) = library_registry::read_library_manifest(&canonical_path) {
                errors.push(failure(LibraryFolderStep::ReadLibraryInfo, ManagementError::from(error)));
                continue;
            }
            let entry = match self.register_with_asset_storage(&library_name_for_folder(&path), Some(canonical_path.to_string_lossy().into_owned()), asset_storage_enabled).await {
                Ok(entry) => entry,
                Err(error) => {
                    errors.push(failure(LibraryFolderStep::SaveLibraryInfo, error));
                    continue;
                }
            };
            let opened = self.finish_created(entry).await;
            match opened {
                Ok(entry) => {
                    // Opening the library already queued its filesystem scan.
                    known_paths.insert(PathBuf::from(entry.storage_locator()), *entry.library_id());
                    created.push(entry);
                }
                Err(error) => errors.push(failure(LibraryFolderStep::OpenLibrary, error)),
            }
        }
        Ok((created, errors))
    }

    pub async fn delete_library(self: &Arc<Self>, library_id: &LibraryId) -> Result<(), ManagementError> {
        let _location = self.config.library_location_lock.lock().await;
        let id = *library_id;
        // Removal needs registry metadata only, even when its database cannot open.
        let device_only = self
            .run(move |this| {
                this.entry_on_storage(&id)?;
                this.bind_to_current_account_on_storage(&id)?;
                this.config.registry.device_only(&id).map_err(ManagementError::from)
            })
            .await?;
        self.remove_local_library(id).await?;
        if device_only {
            self.config.registry.access(move |registry| registry.complete_server_deletion(&id)).await?;
        }
        drop(_location);
        if !device_only {
            if let Err(error) = self.publish_library_deletion(id).await {
                log::warn!("library deletion will resume in the next sync: {error}");
            }
        }
        Ok(())
    }

    pub async fn set_library_asset_storage(self: &Arc<Self>, id: LibraryId, enabled: bool) -> Result<(), ManagementError> {
        let _storage_change = self.config.storage_change_lock.lock().await;
        let configuration = self.config.registry.access(move |registry| registry.configuration(&id)).await?;
        let was_enabled = configuration.storage().uses_bokheim_assets();
        if enabled == was_enabled && self.config.registry.access(move |registry| registry.cloud_storage_reset(&id)).await?.is_none() {
            return Ok(());
        }
        let account = self.account_identity().await?;
        let library = self.handle(&id)?;
        let _quota = if enabled && !was_enabled { Some(self.admit_cloud_capacity(library.cloud_quota_books().await?, 0).await?) } else { None };
        let save_books = !enabled && was_enabled && !configuration.device_only() && (account.is_some() || configuration.has_account());
        if save_books {
            self.ensure_remote_library(id).await?;
        }
        let management = self.clone();
        library
            .change_asset_storage(enabled, save_books, async move {
                management
                    .run(move |this| {
                        this.check_account_identity_on_storage(&account)?;
                        this.config.registry.configure_cloud_storage(&id, enabled, account.as_deref())?;
                        this.update_library_owner_on_storage(&id)?;
                        Ok(())
                    })
                    .await
            })
            .await?;
        // Keep the durable reset intent if applying the runtime policy fails,
        // so reopening can recover from the committed configuration.
        if let Some(reset) = self.config.registry.access(move |registry| registry.cloud_storage_reset(&id)).await? {
            self.config.registry.access(move |registry| registry.acknowledge_cloud_storage_reset(&id, reset)).await?;
        }
        drop(_storage_change);
        if let Err(error) = self.publish_library_changes(id).await {
            log::warn!("cloud storage change will resume in the next sync: {error}");
        }
        library.request_remote_refresh();
        Ok(())
    }
}

fn library_name_for_folder(path: &Path) -> String {
    let display = fs::display_path(&path.to_string_lossy());
    Path::new(&display).file_name().and_then(|name| name.to_str()).filter(|name| !name.trim().is_empty()).map(str::to_owned).unwrap_or(display)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "folder_tests.rs"]
mod folder_tests;

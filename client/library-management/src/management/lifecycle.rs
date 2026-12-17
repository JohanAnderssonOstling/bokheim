use super::{LibraryFolderError, LibraryFolderStep, LibraryService};
use crate::{LibraryId, ManagementError};
use client_platform_runtime::filesystem as fs;
use library_registry::LibraryEntry;
use operation_failure::{Failure, OperationError};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn check_library_folder(path: &Path) -> Result<PathBuf, (LibraryFolderStep, ManagementError)> {
    library_registry::validate_library_folder(path).map_err(|error| {
        let step = if error.kind() == ErrorKind::NotADirectory { LibraryFolderStep::NotAFolder } else { LibraryFolderStep::CheckFolder };
        let error =
            if error.kind() == ErrorKind::NotFound { ManagementError::from(operation_failure::OperationError::classified(operation_failure::Failure::LibraryFolderUnavailable, error.to_string())) } else { ManagementError::from(error) };
        (step, error)
    })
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
            #[cfg(not(target_arch = "wasm32"))]
            if let Err(error) = library_registry::read_library_manifest(&canonical_path) {
                errors.push(failure(LibraryFolderStep::ReadLibraryInfo, ManagementError::from(error)));
                continue;
            }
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
                this.config.registry.device_only(&id)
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

    /// Turning cloud storage on makes a device library an account library under
    /// a new server id. Turning it off brings every book to this device, then
    /// deletes the server library so other devices drop their copy.
    pub async fn set_library_asset_storage(self: &Arc<Self>, id: LibraryId, enabled: bool) -> Result<(), ManagementError> {
        let storage_change = self.config.storage_change_lock.lock().await;
        let configuration = self.config.registry.access(move |registry| registry.configuration(&id)).await?;
        if enabled == configuration.asset_storage_enabled() {
            return Ok(());
        }
        let library = self.handle(&id)?;
        if enabled {
            let account = self.account_identity().await?.ok_or_else(|| ManagementError::from(OperationError::classified(Failure::SignInRequired, "sign in before enabling cloud storage")))?;
            let _quota = self.admit_cloud_capacity(library.cloud_quota_books().await?, 0).await?;
            let expected = Some(account.clone());
            self.run(move |this| {
                this.check_account_identity_on_storage(&expected)?;
                this.config.registry.join_account(&id, &account)
            })
            .await?;
            // The new server id and the reset apply when the library opens again.
            self.retire(&id);
            self.open(&id).await?;
            drop(storage_change);
            self.send_library_list_changed();
            if let Err(error) = self.publish_library_changes(id).await {
                log::warn!("library registration will resume in the next sync: {error}");
            }
            return Ok(());
        }
        let save_books = configuration.has_account();
        if save_books {
            self.ensure_remote_library(id).await?;
        }
        let management = self.clone();
        library
            .change_asset_storage(false, save_books, async move {
                management
                    .run(move |this| {
                        this.config.registry.leave_account(&id)?;
                        this.update_library_owner_on_storage(&id)
                    })
                    .await
            })
            .await?;
        drop(storage_change);
        self.send_library_list_changed();
        if let Err(error) = self.flush_remote_deletions().await {
            log::warn!("server library deletion will resume in the next sync: {error}");
        }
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

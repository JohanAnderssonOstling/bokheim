//! Synchronization status, remote registration, and refresh requests.

use crate::library::requests::SyncBatch;
use super::{LibraryHandle, LibraryResources};
use crate::executor::BackendFuture;
use crate::{LibraryError, LibrarySyncState, LibrarySyncStatus};
use futures_util::TryFutureExt;
use std::sync::atomic::Ordering;

mod policy;

impl LibraryHandle {
    /// Apply ownership only after management commits its registry transition.
    pub fn set_account_owner(&self, owner: Option<String>) {
        self.owner.resources.account.set_owner(owner);
    }

    pub async fn sync_status(&self, signed_in: bool, remote_present: Option<bool>) -> Result<crate::LibrarySyncStatus, LibraryError> {
        let library = &self.owner.resources;
        library.sync_status(signed_in, remote_present).await
    }

    pub fn initialize_background(&self) {
        let mut background = self.owner.background.lock().expect("library background task");
        if background.is_none() && !self.is_closed() {
            *background = Some(crate::executor::spawn(self.owner.resources.clone().background()));
        }
    }

    pub fn request_remote_refresh(&self) {
        if !self.is_closed() {
            self.owner.resources.requests.request(SyncBatch { refresh: true, ..SyncBatch::books([]) });
        }
    }

    pub fn refresh_catalog(&self) {
        if !self.is_closed() {
            self.owner.resources.events.contents_changed();
        }
    }

    /// Durable confirmation used by management to resume registration after restart.
    pub fn remote_registration_identity(&self) -> impl BackendFuture<Result<Option<String>, LibraryError>> + use<> {
        self.database().query(move |database| database.server_library_created()).map_err(LibraryError::from)
    }

    /// Record management's confirmation of this library's server registration.
    /// A newly registered library can sync without waiting for account discovery.
    pub async fn mark_remote_registered(&self, identity: String) -> Result<(), LibraryError> {
        let library = &self.owner.resources;
        let account = library.account.require_session().await?;
        if account.identity() != identity {
            return Err(LibraryError::from(operation_failure::Failure::AccountChanged));
        }
        library.bind_account(account.server_url().as_str())?;
        if library.database.run(move |database| database.set_server_library_created(&identity)).await? {
            library.requests.request(SyncBatch { refresh: true, ..SyncBatch::books([]) });
        }
        Ok(())
    }
}

impl LibraryResources {
    /// Combines library-owned durable sync details with the application-owned
    /// account/discovery snapshot for settings presentation.
    pub(crate) async fn sync_status(&self, signed_in: bool, remote_present: Option<bool>) -> Result<LibrarySyncStatus, LibraryError> {
        let (sync_details, failed_files) = self.database.query(move |database| Ok((database.stored_sync_status()?, database.failed_file_count()?))).await?;
        let state = match signed_in {
            false => LibrarySyncState::LocalOnly,
            true if self.upload_quota_blocked.load(Ordering::Acquire) => LibrarySyncState::CloudStorageFull,
            true if remote_present == Some(false) => LibrarySyncState::RemoteMissing,
            true if sync_details.has_unsynced_changes => LibrarySyncState::SyncPending,
            true if sync_details.last_synced_at.is_none() => {
                if remote_present.is_some() {
                    LibrarySyncState::Receiving
                } else {
                    LibrarySyncState::Checking
                }
            }
            true => LibrarySyncState::Synced,
        };
        Ok(LibrarySyncStatus {
            book_file_activity: self.events.activity(),
            asset_storage_enabled: self.asset_storage_enabled(),
            library_id: self.id,
            state,
            has_unsynced_changes: sync_details.has_unsynced_changes,
            last_synced_at: sync_details.last_synced_at,
            failed_files,
        })
    }
}

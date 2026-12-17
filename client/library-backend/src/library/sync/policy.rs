//! Changes to cloud storage policy and retention of local books.

use crate::library::{requests::SyncBatch, LibraryHandle, LibraryResources};
use crate::{executor, LibraryError};
use crate::placement::FileScope;
use client_platform_runtime::task_scope::OnDrop;
use library_model::{LibraryBusyReason, LibraryUpdate};
use std::future::Future;
use std::sync::atomic::Ordering;

impl LibraryHandle {
    /// Disable eviction immediately, save required local copies, then let the
    /// host commit its storage policy. Preparation failure restores cloud mode.
    pub async fn change_asset_storage(&self, enabled: bool, save_books: bool, commit_policy: impl Future<Output = Result<(), LibraryError>>) -> Result<(), LibraryError> {
        executor::with_io_context(async {
            let _activity = self.owner.resources.events.start_activity(save_books.then_some(LibraryBusyReason::SavingBooks));
            let _files = self.storage().await?;
            let library = &self.owner.resources;
            let flag = library.asset_storage_enabled.clone();
            let events = library.events.clone();
            let restore = library
                .database
                .run(move |_| {
                    let was_enabled = flag.load(Ordering::Acquire);
                    let restore_flag = flag.clone();
                    let restore_events = events.clone();
                    let restore = OnDrop::new(move || {
                        restore_flag.store(was_enabled, Ordering::Release);
                        restore_events.publish(LibraryUpdate::SyncStatusChanged);
                    });
                    if !enabled {
                        flag.store(false, Ordering::Release);
                        events.publish(LibraryUpdate::SyncStatusChanged);
                    }
                    Ok(restore)
                })
                .await?;
            if save_books {
                if !library.remote_ready().await? {
                    return Err(LibraryError::from("library is not registered for this account"));
                }
                library.synchronize().await?;
                library.finish_file_changes(FileScope::All).await?;
                let books = library.database.query(move |database| database.storage_copy_plan()).await?.books.into_iter().map(|book| book.book_id).collect::<Vec<_>>();
                Box::pin(library.download_books_locally(&books)).await?;
                library.events.contents_changed();
            }
            // Only the host's durable commit may release the cloud copies.
            commit_policy.await?;
            restore.disarm();
            library.apply_storage_policy(enabled).await
        })
        .await
    }
}

impl LibraryResources {
    pub(crate) async fn apply_storage_policy(&self, enabled: bool) -> Result<(), LibraryError> {
        let flag = self.asset_storage_enabled.clone();
        let events = self.events.clone();
        let requests = self.requests.clone();
        self.database
            .run(move |database| {
                // Keep eviction disabled even if updating the local cache fails.
                if !enabled {
                    flag.store(false, Ordering::Release);
                }
                database.set_asset_storage_policy(enabled, false)?;
                flag.store(enabled, Ordering::Release);
                requests.request(SyncBatch { refresh: true, ..SyncBatch::books([]) });
                events.publish(LibraryUpdate::SyncStatusChanged);
                Ok(())
            })
            .await
    }
}

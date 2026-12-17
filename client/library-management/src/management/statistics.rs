//! Book storage statistics across registered libraries.
use super::LibraryService;
use crate::{LibraryId, ManagementError};
use futures_util::{StreamExt, stream};
#[cfg(not(target_arch = "wasm32"))]
use library_database::Database;
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct LocalLibraryStorageUsage {
    pub library_id: LibraryId,
    pub library_name: String,
    pub used_bytes: Option<u64>,
    #[serde(default)]
    pub cloud_bytes: Option<u64>,
}

impl LibraryService {
    pub async fn storage_usage(self: &Arc<Self>) -> Result<(Vec<LocalLibraryStorageUsage>, Option<u64>), ManagementError> {
        let libraries = self
            .run(|service| {
                Ok(service
                    .list_on_storage()?
                    .into_iter()
                    .map(|entry| {
                        let id = *entry.library_id();
                        (service.library_asset_storage_enabled_on_storage(&id).ok(), entry, service.try_handle(&id))
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
        let (mut usage, inventories): (Vec<_>, Vec<_>) = stream::iter(libraries.into_iter().map(|(enabled, entry, library)| async move {
            let id = *entry.library_id();
            let available = library.is_some();
            let observed: Result<_, ManagementError> = async {
                if let Some(library) = library {
                    return Ok((library.local_storage_usage().await?, library.cloud_quota_books().await?));
                }
                #[cfg(not(target_arch = "wasm32"))]
                return self
                    .run(move |service| {
                        let entry = service.entry_on_storage(&id)?;
                        let path = service.config.registry.library_database_locator(&id, entry.storage_locator());
                        if !Path::new(&path).is_file() {
                            return Ok((None, Vec::new()));
                        }
                        let database = Database::open(path)?;
                        Ok((database.local_book_storage_bytes()?, database.cloud_quota_books()?))
                    })
                    .await;
                #[cfg(target_arch = "wasm32")]
                Ok((None, Vec::new()))
            }
            .await;
            let known = available && observed.is_ok();
            let (used_bytes, books) = observed.unwrap_or_else(|error| {
                log::warn!("could not read stored local usage for {id}: {error}");
                (None, Vec::new())
            });
            let cloud_bytes = books.iter().try_fold(0_u64, |bytes, book| bytes.checked_add(book.size_bytes));
            let usage = LocalLibraryStorageUsage { library_id: id, library_name: entry.library_name().to_owned(), used_bytes, cloud_bytes };
            // Enabled libraries without a usable open inventory keep pending usage unknown.
            let inventory = enabled.filter(|&enabled| !enabled || known).map(|enabled| if enabled { books } else { Vec::new() });
            (usage, inventory)
        }))
        .buffered(4)
        .unzip()
        .await;
        let pending = inventories.into_iter().collect::<Option<Vec<_>>>().and_then(|pages| super::quota::pending_cloud_bytes(pages.into_iter().flatten()));
        usage.sort_by(|left, right| left.library_name.cmp(&right.library_name));
        Ok((usage, pending))
    }
}

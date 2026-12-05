use crate::{BookId, LibraryId, LibrarySyncStatus};

use account_client::AccountStatus;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerLibraryStorageUsage {
    pub library_id: LibraryId,
    pub library_name: String,
    pub used_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerBookStorageUsage {
    pub book_id: BookId,
    pub title: String,
    pub used_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct AccountSnapshot {
    pub account: AccountStatus,
    pub storage_usage: Option<account_contract::StorageUsage>,
    pub pending_cloud_bytes: Option<u64>,
    pub sync_statuses: Vec<LibrarySyncStatus>,
    pub server_storage_usage: Option<Vec<ServerLibraryStorageUsage>>,
    pub server_book_storage_usage: Option<Vec<ServerBookStorageUsage>>,
}

impl AccountSnapshot {
    pub(super) fn empty(account: AccountStatus) -> Self {
        Self { account, storage_usage: None, pending_cloud_bytes: None, sync_statuses: Vec::new(), server_storage_usage: None, server_book_storage_usage: None }
    }
}

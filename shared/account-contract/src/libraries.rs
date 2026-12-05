//! Account-owned libraries and storage configuration.

use crate::{LibraryId, LibraryStorage};

/// An account library's identity, name, and storage configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryDefinition {
    pub library_id: LibraryId,
    pub library_name: String,
    pub storage: LibraryStorage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudStorageChange {
    pub change_id: uuid::Uuid,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryCloudStorage {
    pub library_id: LibraryId,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteLibraryResponse {
    pub library_id: LibraryId,
}

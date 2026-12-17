//! Account-owned libraries. Every account library keeps its books in cloud storage.

use crate::LibraryId;

/// An account library's identity and name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryDefinition {
    pub library_id: LibraryId,
    pub library_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteLibraryResponse {
    pub library_id: LibraryId,
}

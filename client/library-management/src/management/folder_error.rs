//! Folder names and failed steps stay structured in command failures.
use std::{error::Error, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryFolderStep {
    CheckFolder,
    NotAFolder,
    ReadLibraryInfo,
    SaveLibraryInfo,
    OpenLibrary,
}

#[derive(Clone, Debug)]
pub struct LibraryFolderError {
    pub folder_name: Option<String>,
    pub step: LibraryFolderStep,
    pub error: Arc<dyn Error + Send + Sync>,
}

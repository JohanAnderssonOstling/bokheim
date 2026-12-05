//! Library workflows and GPUI state shared by browser pages and navigation.

pub(crate) mod browser;
mod context;
mod imports;
mod update_bridge;

pub(crate) use context::LibraryContext;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use imports::import_update;
pub(crate) use imports::{present_import, watch_import};
pub(crate) use library_backend::client::undo::{UndoEntry, UndoStack};
pub(crate) use update_bridge::LibraryAnnotationsChanged;
pub(crate) use update_bridge::{LibraryContentsChanged, LibraryFileActionsChanged, LibraryUpdateBridge, initial_download_state};

pub(crate) use library_backend::client::organization::FolderPlacement;

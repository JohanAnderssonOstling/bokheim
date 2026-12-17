//! Library-scoped pages and services.
//!
//! Each library session owns its current page, while folder and subject pages
//! own their nested navigation.

pub(crate) mod operations;
mod pages;
pub(crate) mod session;
pub(crate) use session::LibrarySession;
pub(crate) mod services;
mod widgets;

pub(crate) use self::pages::browse::{BrowseKind, BrowsePage, HomePage};
pub(crate) use self::pages::notebook::NotebookPage;
pub(crate) use self::pages::trash::TrashPage;
pub(crate) use self::services::{LibraryContext, LibraryFileActionsChanged, LibraryUpdateBridge, UndoEntry, UndoStack};
pub(crate) use self::widgets::evict_covers;

#[cfg(test)]
pub(crate) use library_backend::client::undo::UndoStep;

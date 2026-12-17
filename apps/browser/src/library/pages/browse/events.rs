//! Requests shared by cards, sections and table rows.
use super::{drag_drop::FolderDrop, listing::BrowseItem, page::BrowseSplitSide};
use gpui::{App, Pixels, Point, SharedString, Window};
use library_model::{BookCardRow, BrowseLocation, DirId};
use std::rc::Rc;

/// What a listing asks its containing page to do.
pub(super) enum BrowseEvent {
    OpenChild(BrowseLocation),
    OpenBook(BookCardRow, Point<Pixels>),
    ItemMenu(BrowseItem, Point<Pixels>),
    SplitChild(BrowseLocation, BrowseSplitSide),
    /// A menu over these items, at a window position.
    ItemsMenu(Vec<BrowseItem>, Point<Pixels>),
    /// A menu over open space, at a window position.
    SpaceMenu(Point<Pixels>),
    /// Add content directly to a folder container.
    FolderContentsMenu(DirId, Point<Pixels>),
    Download(BrowseLocation),
    /// Files to import or library items to place into this folder.
    DropOnto(DirId, SharedString, FolderDrop),
}

pub(super) type BrowseEvents = Rc<dyn Fn(BrowseEvent, &mut Window, &mut App)>;

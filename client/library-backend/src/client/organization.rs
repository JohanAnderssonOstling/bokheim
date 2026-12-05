//! Batch organization, partial outcomes, and inverse operations.
use super::undo::{UndoEntry, UndoStep};
use crate::{BookId, DirId, LibraryClient, LibraryError};
use library_model::LibraryFolderDestination;
use std::collections::HashMap;
use std::iter::successors;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderPlacement {
    Copy,
    Move,
}

#[derive(Clone, Copy)]
pub enum TargetOperation {
    Place(FolderPlacement, DirId),
    Remove,
}

/// Folders and book placements selected for one library command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderTargets {
    pub folders: Vec<DirId>,
    pub folder_parents: HashMap<DirId, DirId>,
    pub books: Vec<BookId>,
    /// Holder of selected books and fallback parent of selected folders.
    pub source: Option<DirId>,
}

impl FolderTargets {
    /// Use one source when all selected folders share a parent.
    pub fn normalize_source(&mut self) {
        let Some(parent) = self.folders.first().and_then(|id| self.folder_parents.get(id)).copied() else { return };
        if self.books.is_empty() && self.all_in_folder(parent) {
            self.source = Some(parent);
            self.folder_parents.clear();
        }
    }

    /// Exclude selected folders and their descendants using the stored tree.
    pub fn retain_destinations(&self, destinations: &mut Vec<LibraryFolderDestination>) {
        if !self.folders.is_empty() {
            let parents: HashMap<_, _> = destinations.iter().map(|folder| (folder.id, folder.parent_id)).collect();
            destinations.retain(|folder| successors(Some(folder.id), |id| parents.get(id).copied().flatten()).all(|id| !self.folders.contains(&id)));
        }
    }

    /// Whether dropping these into `destination` would do anything: a folder
    /// cannot go into itself, and a drop that leaves everything where it is
    /// has nothing to ask about.
    pub fn accepts(&self, destination: DirId) -> bool {
        !self.folders.contains(&destination) && !self.all_in_folder(destination)
    }

    pub fn all_in_folder(&self, directory: DirId) -> bool {
        (self.books.is_empty() || self.source == Some(directory)) && self.folders.iter().all(|folder| self.folder_parents.get(folder).copied().or(self.source) == Some(directory))
    }

    pub fn len(&self) -> usize {
        self.folders.len() + self.books.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub struct OrganizationOutcome {
    pub result: Result<(), LibraryError>,
    pub completed_books: Vec<BookId>,
    pub undo: UndoEntry,
}

impl OrganizationOutcome {
    fn failed(error: LibraryError) -> Self {
        Self { result: Err(error), completed_books: Vec::new(), undo: UndoEntry::new("") }
    }
}

impl LibraryClient {
    pub async fn organize(&self, targets: FolderTargets, operation: TargetOperation, label: String) -> OrganizationOutcome {
        let library = self.clone();
        self.owned(async move {
            let mut undo = UndoEntry::new(label);
            let mut completed_books = Vec::new();
            let result = operation.apply(&library, targets, &mut undo, &mut completed_books).await;
            OrganizationOutcome { result, completed_books, undo }
        })
        .await
        .unwrap_or_else(OrganizationOutcome::failed)
    }

    pub async fn execute_books(&self, command: BookCommand, books: Vec<BookId>) -> OrganizationOutcome {
        let library = self.clone();
        self.owned(async move {
            let mut undo = UndoEntry::new("");
            let mut completed_books = Vec::new();
            let result = async {
                for book in books {
                    if let Some(step) = command.execute_one(&library, book).await? {
                        undo.push(step);
                    }
                    completed_books.push(book);
                }
                Ok(())
            }
            .await;
            OrganizationOutcome { result, completed_books, undo }
        })
        .await
        .unwrap_or_else(OrganizationOutcome::failed)
    }

    pub async fn evict_selection_downloads(&self, targets: FolderTargets) -> Result<(), LibraryError> {
        let library = self.clone();
        self.owned(async move {
            for book in targets.books {
                library.remove_local_book_copy(book).await?;
            }
            for folder in targets.folders {
                library.evict_folder_downloads(folder).await?;
            }
            Ok(())
        })
        .await?
    }

    /// Return a reversible rename using the current stored name.
    pub async fn rename_directory_undoable(&self, directory: DirId, name: String) -> Result<(String, UndoEntry), LibraryError> {
        let library = self.clone();
        self.owned(async move {
            let previous = library.folder_name(directory).await?;
            library.rename_directory(directory, name).await?;
            Ok((previous.clone(), UndoEntry::new("").with(UndoStep::RenameDirectory { directory, name: previous })))
        })
        .await?
    }
}

impl TargetOperation {
    async fn apply(self, library: &LibraryClient, targets: FolderTargets, entry: &mut UndoEntry, completed_books: &mut Vec<BookId>) -> Result<(), LibraryError> {
        let source = targets.source;
        entry
            .record(targets.folders, |folder| {
                let parent = targets.folder_parents.get(&folder).copied().or(source);
                async move {
                    match self {
                        Self::Place(FolderPlacement::Copy, destination) => library.copy_directory(folder, destination).await.map(|copy| UndoStep::TrashDirectory { directory: copy }),
                        Self::Place(FolderPlacement::Move, destination) => {
                            let parent = parent.ok_or("folder move requires a source folder")?;
                            library.move_directory(folder, destination).await.map(|_| UndoStep::MoveDirectory { directory: folder, parent })
                        }
                        Self::Remove => library.move_directory_to_trash(folder).await.map(|_| UndoStep::RestoreDirectory { directory: folder, parent }),
                    }
                }
            })
            .await?;
        for book in targets.books {
            let step = match self {
                Self::Place(FolderPlacement::Copy, destination) => library.copy_book_to_directory(book, source, destination).await?.then_some(UndoStep::RemoveBookFromDirectory { book, directory: destination }),
                Self::Place(FolderPlacement::Move, destination) => {
                    let source = match source {
                        Some(source) => source,
                        None => library.book_detail(book).await?.source_directory_id.ok_or("book has no source folder")?.parse()?,
                    };
                    if source == destination {
                        completed_books.push(book);
                        continue;
                    }
                    if library.move_book_placement(book, source, destination).await? {
                        entry.push(UndoStep::RemoveBookFromDirectory { book, directory: destination });
                    }
                    Some(UndoStep::RestoreBookPlacement { book, directory: source })
                }
                Self::Remove => {
                    let source = source.ok_or("book removal requires a source folder")?;
                    BookCommand::RemoveFromFolder(source).execute_one(library, book).await?
                }
            };
            if let Some(step) = step {
                entry.push(step);
            }
            completed_books.push(book);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum BookCommand {
    RemoveFromFolder(DirId),
    Trash,
    RemoveDownload,
    SetRead(bool),
}

impl BookCommand {
    async fn execute_one(self, library: &LibraryClient, book: BookId) -> Result<Option<UndoStep>, LibraryError> {
        let inverse = match self {
            Self::RemoveFromFolder(directory) => {
                library.remove_book_from_directory(book, directory).await?;
                Some(UndoStep::RestoreBookPlacement { book, directory })
            }
            Self::Trash => {
                library.move_book_to_trash(book).await?;
                Some(UndoStep::RestoreBook { book })
            }
            Self::RemoveDownload => {
                library.remove_local_book_copy(book).await?;
                None
            }
            Self::SetRead(read) => {
                library.set_book_read(book, read).await?;
                None
            }
        };
        Ok(inverse)
    }
}

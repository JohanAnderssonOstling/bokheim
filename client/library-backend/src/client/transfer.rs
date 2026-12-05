//! Copy first, then atomically remove a revalidated source selection.
use super::LibraryClient;
use crate::LibraryError;
use content_address::BookId;
use library_database::transfer::TransferPlan;
pub use library_database::transfer::TransferSelection;
use library_model::DirId;
use std::collections::HashMap;

#[derive(Default, Debug)]
pub struct LibraryTransferOutcome {
    pub created_folders: Vec<DirId>,
    pub created_placements: Vec<(BookId, DirId)>,
    pub removed_folders: Vec<(DirId, Option<DirId>)>,
    pub removed_placements: Vec<(BookId, DirId)>,
    /// Completed destination changes remain undoable after a partial failure.
    pub error: Option<LibraryError>,
}
impl LibraryTransferOutcome {
    pub fn undo_entry(&self, source: &LibraryClient, label: String) -> super::undo::UndoEntry {
        use super::undo::{UndoEntry, UndoStep};
        let mut entry = UndoEntry::new(label);
        for &directory in &self.created_folders {
            entry.push(UndoStep::TrashDirectory { directory });
        }
        for &(book, directory) in &self.created_placements {
            entry.push(UndoStep::RemoveBookFromDirectory { book, directory });
        }
        // Reverse execution restores the source before removing destination changes.
        for &(directory, parent) in &self.removed_folders {
            entry.push_in(source, UndoStep::RestoreDirectory { directory, parent });
        }
        for &(book, directory) in &self.removed_placements {
            entry.push_in(source, UndoStep::RestoreBookPlacement { book, directory });
        }
        entry
    }
}
impl LibraryClient {
    pub async fn transfer_from(&self, source: &LibraryClient, selection: TransferSelection, destination: DirId, move_source: bool) -> LibraryTransferOutcome {
        let mut outcome = LibraryTransferOutcome::default();
        if let Err(error) = self.transfer_from_inner(source, selection, destination, move_source, &mut outcome).await {
            outcome.error = Some(error);
        }
        outcome
    }
    async fn transfer_from_inner(&self, source: &LibraryClient, selection: TransferSelection, destination: DirId, move_source: bool, outcome: &mut LibraryTransferOutcome) -> Result<(), LibraryError> {
        if self.id() == source.id() {
            return Err("use ordinary placement operations within one library".into());
        }
        if !self.folder_destinations().await?.iter().any(|folder| folder.id == destination) {
            return Err("destination folder is unavailable".into());
        }
        let plan: TransferPlan = source.transfer_plan(selection).await?;
        let mut folders = HashMap::new();
        for folder in &plan.folders {
            let parent = if plan.roots.contains(&folder.id) { destination } else { *folders.get(&folder.parent_id.ok_or("source folder has no parent")?).ok_or("source folder hierarchy is incomplete")? };
            let copy: DirId = self.create_directory(parent, folder.label.clone()).await?;
            folders.insert(folder.id, copy);
            if plan.roots.contains(&folder.id) {
                outcome.created_folders.push(copy);
            }
        }
        for book in &plan.books {
            let parent = if book.direct { destination } else { *folders.get(&book.directory).ok_or("destination folder hierarchy is incomplete")? };
            let resource = source.export_transfer_book(book.book_id).await?;
            let imported = self.import_transfer_book(parent, book.file_name.clone(), resource).await?;
            // Entire imported trees are already covered by their root's undo.
            if imported.created && book.direct {
                outcome.created_placements.push((imported.book_id, parent));
            }
        }
        // No source mutation occurs until ALL destination commits succeed.
        if move_source {
            source.remove_transferred_selection(plan.clone()).await?;
            for root in &plan.roots {
                let folder = plan.folders.iter().find(|folder| folder.id == *root).ok_or("source root is missing")?;
                outcome.removed_folders.push((*root, folder.parent_id));
            }
            outcome.removed_placements.extend(plan.books.iter().filter(|book| book.direct).map(|book| (book.book_id, book.directory)));
        }
        Ok(())
    }
}

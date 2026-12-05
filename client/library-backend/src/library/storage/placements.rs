//! Directory changes and book placements within one library.

use crate::library::LibraryHandle;
use crate::{LibraryError, BookId, DirId};
use library_model::filenames;

impl LibraryHandle {
    pub(crate) async fn folder_name(&self, directory: DirId) -> Result<String, LibraryError> {
        Ok(self.database().run(move |database| database.folder_destination(&directory)).await?.ok_or("folder is unavailable")?.label)
    }

    pub async fn create_directory(&self, parent_id: DirId, name: String) -> Result<DirId, LibraryError> {
        let name = filenames::validate_component(name.trim())?;
        self.apply_contents(move |database| {
            let directory = database.create_directory(&parent_id, &name)?.id;
            Ok((directory, Vec::new(), vec![directory]))
        })
        .await
    }

    pub async fn rename_directory(&self, directory_id: DirId, name: String) -> Result<String, LibraryError> {
        let name = filenames::validate_component(&name)?;
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.move_directory(&directory_id, None, Some(&name))).await
    }

    pub async fn move_directory(&self, directory_id: DirId, parent_id: DirId) -> Result<String, LibraryError> {
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.move_directory(&directory_id, Some(&parent_id), None)).await
    }

    pub async fn copy_directory(&self, directory_id: DirId, parent_id: DirId) -> Result<DirId, LibraryError> {
        self.apply_contents(move |database| {
            let copy = database.copy_directory(&directory_id, &parent_id)?;
            let (books, directories) = database.file_change_scope(Vec::new(), vec![copy])?;
            Ok((copy, books, directories))
        })
        .await
    }

    pub async fn restore_book_placement(&self, book_id: BookId, directory_id: DirId) -> Result<(), LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], vec![directory_id])), move |database| database.restore_book_placement(&book_id, &directory_id)).await?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let storage = self.storage().await?;
            let paths = self.database().run(move |database| database.book_paths(&book_id)).await?;
            if !storage.book_exists(&book_id, &paths).await? {
                self.owner.resources.request_downloads(&[book_id])?;
            }
        }
        Ok(())
    }

    pub async fn copy_book_to_directory(&self, book_id: BookId, source_id: Option<DirId>, destination_id: DirId) -> Result<bool, LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], vec![destination_id])), move |database| database.copy_book_to_directory(&book_id, source_id.as_ref(), &destination_id)).await
    }

    pub async fn remove_book_from_directory(&self, book_id: BookId, source_id: DirId) -> Result<bool, LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], Vec::new())), move |database| database.remove_book_placement(&book_id, &source_id)).await
    }

    pub async fn move_book_placement(&self, book_id: BookId, source_id: DirId, destination_id: DirId) -> Result<bool, LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], vec![source_id, destination_id])), move |database| database.move_book_placement(&book_id, &source_id, &destination_id)).await
    }
}

//! Moving library contents to trash, restoring them, and permanent removal.

use crate::library::LibraryHandle;
use crate::{LibraryError, BookId, DirId};

impl LibraryHandle {
    pub async fn trash(&self) -> Result<library_model::LibraryTrashView, LibraryError> {
        let database = self.database();
        Ok(database.run(move |database| database.library_trash()).await?)
    }

    pub async fn restore_book(&self, book_id: BookId) -> Result<(), LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], Vec::new())), move |database| database.restore_book(&book_id)).await
    }

    pub async fn restore_directory(&self, directory_id: DirId, parent_id: Option<DirId>) -> Result<String, LibraryError> {
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.restore_directory(&directory_id, parent_id.as_ref())).await
    }

    pub async fn purge_book(&self, book_id: BookId) -> Result<(), LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], Vec::new())), move |database| database.purge_book(&book_id)).await
    }

    pub async fn purge_directory(&self, directory_id: DirId) -> Result<(), LibraryError> {
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.purge_directory(&directory_id)).await
    }

    pub async fn empty_trash(&self) -> Result<(), LibraryError> {
        self.change_contents(
            |database| {
                let trash = database.library_trash()?;
                database.file_change_scope(trash.books.into_iter().map(|book| book.book_id).collect(), trash.folders.into_iter().map(|folder| folder.id).collect())
            },
            |database| database.empty_trash().map(|_| ()),
        )
        .await
    }

    pub async fn move_book_to_trash(&self, book_id: BookId) -> Result<(), LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], Vec::new())), move |database| database.trash_book(&book_id)).await
    }

    pub async fn move_directory_to_trash(&self, directory_id: DirId) -> Result<(), LibraryError> {
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.trash_directory(&directory_id)).await
    }
}

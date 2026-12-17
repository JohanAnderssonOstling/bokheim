//! Moving library contents to trash, restoring them, and permanent removal.

use crate::placement::FileScope;
use crate::library::LibraryHandle;
use crate::{BookId, DirId, LibraryError};

impl LibraryHandle {
    pub async fn trash(&self) -> Result<library_model::LibraryTrashView, LibraryError> {
        self.database().query(move |database| database.library_trash()).await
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
        self.purge_trash(Some(directory_id)).await
    }

    pub async fn empty_trash(&self) -> Result<(), LibraryError> {
        self.purge_trash(None).await
    }

    async fn purge_trash(&self, root: Option<DirId>) -> Result<(), LibraryError> {
        let database = self.database();
        let _storage = self.storage().await?;
        let (mut books, mut directories) = (Vec::new(), Vec::new());
        for command in database.query(move |database| database.prepare_trash_purge(root)).await? {
            let (changed_books, changed_directories) = database.run(command).await?;
            books.extend(changed_books);
            directories.extend(changed_directories);
        }
        self.owner.resources.finish_file_changes(FileScope::Books(books, directories)).await
    }

    pub async fn move_book_to_trash(&self, book_id: BookId) -> Result<(), LibraryError> {
        self.change_contents(move |_| Ok((vec![book_id], Vec::new())), move |database| database.trash_book(&book_id)).await
    }

    pub async fn move_directory_to_trash(&self, directory_id: DirId) -> Result<(), LibraryError> {
        self.change_contents(move |database| database.file_change_scope(Vec::new(), vec![directory_id]), move |database| database.trash_directory(&directory_id)).await
    }
}

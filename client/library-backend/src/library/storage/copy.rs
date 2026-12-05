//! Selection transfer planning and cleanup.

use crate::library::LibraryHandle;
use crate::{LibraryError, BookId};

impl LibraryHandle {
    pub async fn book_storage_titles(&self, books: Vec<BookId>) -> Result<Vec<(BookId, String)>, LibraryError> {
        let database = self.database();
        Ok(database.run(move |database| database.book_storage_titles(&books)).await?)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn transfer_plan(&self, selection: library_database::transfer::TransferSelection) -> Result<library_database::transfer::TransferPlan, LibraryError> {
        let database = self.database();
        Ok(database.run(move |database| database.transfer_plan(selection)).await?)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn remove_transferred_selection(&self, plan: library_database::transfer::TransferPlan) -> Result<(), LibraryError> {
        let books = plan.books.iter().map(|book| book.book_id).collect();
        let directories = plan.folders.iter().map(|folder| folder.id).collect();
        self.change_contents(move |database| database.file_change_scope(books, directories), move |database| database.remove_transferred_selection(&plan)).await
    }
}

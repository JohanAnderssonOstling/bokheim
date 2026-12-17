//! Reading positions, chapter status, and finished-book state.

use crate::client::persistence::ReadingPositionUpdate;
use crate::executor::BackendFuture;
use crate::library::LibraryHandle;
use crate::BookId;
use book_model::BookLocation;
use library_database::DatabaseError;

impl LibraryHandle {
    pub fn reading_position(&self, book_id: BookId) -> impl BackendFuture<Result<Option<BookLocation>, DatabaseError>> + use<> {
        self.database().query(move |database| database.reading_position(&book_id))
    }

    /// Reset completion for every chapter, retaining the reading position.
    pub fn reset_read_status(&self, book_id: BookId) -> impl BackendFuture<Result<book_model::ChapterReadStatus, DatabaseError>> + use<> {
        self.database().run(move |database| {
            database.reset_read_status(&book_id)?;
            database.chapter_read_status(&book_id)
        })
    }

    pub fn update_reading_position(&self, book_id: BookId, update: ReadingPositionUpdate) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        self.database().run(move |database| database.update_reading_position(&book_id, &update.position, Some(update.percent), update.entry.as_ref()).map(|_| ()))
    }

    pub async fn set_book_read(&self, book_id: BookId, read: bool) -> Result<(), DatabaseError> {
        self.database().run(move |database| database.set_book_read(&book_id, read).map(|_| ())).await
    }
}

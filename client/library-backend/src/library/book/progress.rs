//! Reading positions, chapter status, and finished-book state.

use crate::client::persistence::ReadingPositionUpdate;
use crate::executor::BackendFuture;
use crate::library::LibraryHandle;
use crate::BookId;
use library_database::DatabaseError;
use library_model::LibraryUpdate;
use book_model::BookLocation;

impl LibraryHandle {
    pub fn reading_position(&self, book_id: BookId) -> impl BackendFuture<Result<Option<BookLocation>, DatabaseError>> + use<> {
        self.database().local(move |database| database.reading_position(&book_id))
    }

    /// Reset completion for every chapter, retaining the reading position.
    pub fn reset_read_status(&self, book_id: BookId) -> impl BackendFuture<Result<book_model::ChapterReadStatus, DatabaseError>> + use<> {
        let requests = self.owner.resources.requests.clone();
        self.database()
            .local(move |database| {
                if database.reset_read_status(&book_id)? {
                    requests.request_publication();
                }
                database.chapter_read_status(&book_id)
            })
    }

    pub fn update_reading_position(&self, book_id: BookId, update: ReadingPositionUpdate) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        let requests = self.owner.resources.requests.clone();
        let database = self.database().clone();
        async move {
            database.run(move |database| {
                if database.update_reading_position(&book_id, &update.position, Some(update.percent), update.entry.as_ref())? {
                    requests.request_publication();
                }
                Ok(())
            }).await
        }
    }

    pub async fn set_book_read(&self, book_id: BookId, read: bool) -> Result<(), DatabaseError> {
        let session = &self.owner.resources;
        let database = self.database();
        if database.local(move |database| database.set_book_read(&book_id, read)).await? {
            session.requests.request_publication();
            session.events.publish(LibraryUpdate::Contents);
        }
        Ok(())
    }
}

//! Reader annotations, notebook queries, and annotation export.

use crate::executor::BackendFuture;
use crate::library::LibraryHandle;
use crate::{BookId, LibraryError};
use library_database::DatabaseError;
use library_model::LibraryUpdate;

impl LibraryHandle {
    pub async fn annotations(&self, book_id: BookId) -> Result<Vec<book_model::Annotation>, DatabaseError> {
        let database = self.database();
        Ok(database.run(move |database| database.annotations(book_id)).await?)
    }

    pub fn annotation(&self, book_id: BookId, annotation_id: String) -> impl BackendFuture<Result<Option<book_model::Annotation>, DatabaseError>> + use<> {
        self.database().local(move |database| database.annotation(book_id, &annotation_id))
    }

    pub async fn reader_annotations(&self, book_id: BookId) -> Result<(Vec<book_model::Annotation>, Vec<library_model::RecurringAnnotation>), DatabaseError> {
        Ok(self.database().run(move |database| Ok((database.annotations(book_id)?, database.library_recurring_annotations(book_id)?))).await?)
    }

    pub async fn notebook_annotations(&self, query: library_model::NotebookQuery, revision: String, book: BookId, offset: usize) -> Result<Option<library_model::NotebookAnnotationPage>, DatabaseError> {
        let database = self.database();
        Ok(database.run(move |database| database.notebook_annotations(&query, &revision, book, offset)).await?)
    }

    pub fn upsert_annotation(&self, annotation: book_model::Annotation) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        let events = self.owner.resources.events.clone();
        self.database()
            .local(move |database| {
                database.upsert_annotation(&annotation)?;
                events.publish(LibraryUpdate::Annotations);
                Ok(())
            })
    }

    pub fn delete_annotation(&self, annotation_id: String, modified_at: i64) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        let events = self.owner.resources.events.clone();
        self.database()
            .local(move |database| {
                database.delete_annotation(&annotation_id, modified_at)?;
                events.publish(LibraryUpdate::Annotations);
                Ok(())
            })
    }

    pub async fn annotation_export_snapshot(&self) -> Result<Vec<library_model::AnnotationExportBook>, DatabaseError> {
        let database = self.database();
        Ok(database.run(move |database| database.annotation_export_snapshot()).await?)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn export_annotations(&self, options: library_model::AnnotationExportOptions) -> Result<library_model::AnnotationExportReport, LibraryError> {
        self.run_io(async {
            let library = &self.owner.resources;
            let storage = self.storage().await?;
            Ok(library_annotation_export::export(self.database(), &storage, library.id, options).await?)
        })
        .await
    }
}

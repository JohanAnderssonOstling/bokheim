//! Reader annotations, notebook queries, and annotation export.

use crate::BookId;
use crate::executor::BackendFuture;
use crate::library::LibraryHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::{LibraryError, executor};
use library_database::DatabaseError;

impl LibraryHandle {
    pub async fn annotations(&self, book_id: BookId) -> Result<Vec<book_model::Annotation>, DatabaseError> {
        self.database().query(move |database| database.annotations(book_id)).await
    }

    pub fn annotation(&self, book_id: BookId, annotation_id: String) -> impl BackendFuture<Result<Option<book_model::Annotation>, DatabaseError>> + use<> {
        self.database().query(move |database| database.annotation(book_id, &annotation_id))
    }

    pub async fn reader_annotations(&self, book_id: BookId) -> Result<(Vec<book_model::Annotation>, Vec<library_model::RecurringAnnotation>), DatabaseError> {
        self.database().query(move |database| Ok((database.annotations(book_id)?, database.library_recurring_annotations(book_id)?))).await
    }

    pub async fn notebook_annotations(&self, query: library_model::NotebookQuery, book: BookId, offset: usize) -> Result<library_model::NotebookAnnotationPage, DatabaseError> {
        self.database().query(move |database| database.notebook_annotations(&query, book, offset)).await
    }

    pub fn upsert_annotation(&self, annotation: book_model::Annotation) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        self.database().run(move |database| database.upsert_annotation(&annotation))
    }

    pub fn delete_annotation(&self, annotation_id: String, modified_at: i64) -> impl BackendFuture<Result<(), DatabaseError>> + use<> {
        self.database().run(move |database| database.delete_annotation(&annotation_id, modified_at))
    }

    pub async fn annotation_export_snapshot(&self) -> Result<Vec<library_model::AnnotationExportBook>, DatabaseError> {
        self.database().query(move |database| database.annotation_export_snapshot()).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub async fn export_annotations(&self, options: library_model::AnnotationExportOptions) -> Result<library_model::AnnotationExportReport, LibraryError> {
        executor::with_io_context(async {
            let library = &self.owner.resources;
            let storage = self.storage().await?;
            Ok(library_annotation_export::export(self.database(), &storage, library.id, options).await?)
        })
        .await
    }
}

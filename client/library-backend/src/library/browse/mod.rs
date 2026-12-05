//! Library browsing, details, and text search.

use crate::library::LibraryHandle;
use crate::{BookId, LibraryBrowseData};
use library_database::DatabaseError;
use library_model::{BookCardRow, BookDetail, BookSource, BrowseHierarchy, LibraryBrowseQuery};

pub(super) mod text_search;

impl LibraryHandle {
    pub async fn catalog_selection_books(&self, queries: Vec<LibraryBrowseQuery>) -> Result<Vec<BookCardRow>, DatabaseError> {
        Ok(self.database().run(move |database| database.catalog_selection_books(&queries)).await?)
    }

    pub async fn browse_hierarchy(&self, query: LibraryBrowseQuery) -> Result<BrowseHierarchy, DatabaseError> {
        Ok(self.database().run(move |database| database.browse_hierarchy(&query)).await?)
    }

    pub async fn book_count(&self) -> Result<usize, DatabaseError> {
        let database = self.database();
        Ok(database.local(move |database| database.book_count()).await?)
    }

    pub async fn library_language_counts(&self) -> Result<Vec<library_model::LibraryLanguageCount>, DatabaseError> {
        let database = self.database();
        Ok(database.run(move |database| database.library_language_counts()).await?)
    }

    pub async fn folder_destinations(&self) -> Result<Vec<library_model::LibraryFolderDestination>, DatabaseError> {
        let database = self.database();
        Ok(database.run(move |database| database.folder_destinations()).await?)
    }

    pub async fn browse(&self, query: LibraryBrowseQuery) -> Result<LibraryBrowseData, DatabaseError> {
        Ok(self.database().run(move |database| database.browse(&query)).await?)
    }

    pub async fn book_detail(&self, book_id: BookId) -> Result<BookDetail, DatabaseError> {
        let database = self.database();
        Ok(database.local(move |database| database.browse_book_detail(&book_id)).await?)
    }

    /// Resolve details for a library book or catalog entry, retaining its library.
    pub async fn book_source_detail(self, source: BookSource) -> Result<BookDetail, DatabaseError> {
        match source {
            BookSource::Library { book_id } | BookSource::Catalog { book_id } => self.book_detail(book_id).await,
            BookSource::ExternalCatalog { entry, .. } => Ok(self.database().run(move |database| database.external_catalog_detail(entry)).await?),
        }
    }
}

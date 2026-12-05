//! Library browse pages, hierarchy projections, home, and authors.

use crate::DatabaseError;
use content_address::BookId;
use library_model::NotebookContents;
use std::{collections::HashMap, sync::Arc};
mod author_query;
mod books;
mod cards;
mod catalog;
pub(crate) mod facets;
pub(crate) mod options;
mod ordering;
mod profile;
pub(crate) mod result;
pub(crate) mod revision;
pub mod rows;
mod snapshot;
use options::BrowseOptions;
use rows::{invalid_integer_column, invalid_text_column, parse_uuid_column};
pub(crate) mod folders;
pub(crate) mod home;
pub(crate) mod library;
pub(crate) mod subjects;
pub(crate) mod text;

use include_sqlite_sql::include_sql;

use library_model::{BrowseEntry, BrowseHierarchy, BrowseLocation, BrowseRow, LibraryBrowseQuery};

/// Library-owned browse page returned to any UI transport.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct LibraryBrowseData {
    pub entries: Arc<[BrowseEntry]>,
    pub path: Vec<library_model::BrowsePathSegment>,
    pub language_counts: Vec<library_model::LibraryLanguageCount>,
    pub format_counts: Vec<library_model::LibraryFormatCount>,
    pub revision: String,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub notebook: HashMap<BookId, NotebookContents>,
}

impl crate::Database {
    /// Complete packed navigation, without preparing or hydrating book cards.
    pub fn browse_hierarchy(&self, query: &LibraryBrowseQuery) -> Result<BrowseHierarchy, DatabaseError> {
        let mut options = BrowseOptions::from_query(query);
        options.search.clear();
        match query.location {
            BrowseLocation::Subject(_) => self.with_browse_snapshot(|| self.subject_snapshot(subjects::Books::Library, None, Some(&options)).map(|snapshot| snapshot.hierarchy)),
            BrowseLocation::Catalog(_) => crate::catalog::read_snapshot(|catalog, _| self.with_browse_snapshot(|| self.subject_snapshot(subjects::Books::Catalog, Some(catalog), Some(&options)).map(|snapshot| snapshot.hierarchy))),
            BrowseLocation::Folder(root) => self.with_browse_snapshot(|| self.folder_hierarchy(root, &options)),
            _ => Err(DatabaseError::from("browse location has no hierarchy")),
        }
    }
}

include_sql!("src/browse/sql/folders.sql");
include_sql!("src/browse/sql/subjects.sql");
include_sql!("src/browse/sql/home.sql");
include_sql!("src/browse/sql/detail.sql");
include_sql!("src/browse/sql/counts.sql");
include_sql!("src/browse/sql/cards.sql");
include_sql!("src/browse/sql/books.sql");

impl crate::Database {
    /// Books with a live placement, as the carousels display them.
    pub fn book_count(&self) -> Result<usize, DatabaseError> {
        let count = self.connection.count_all_books(|row| row.get::<_, i64>(0))?;
        usize::try_from(count).map_err(|_| DatabaseError::from("library book count must not be negative"))
    }
}

// Browse requests execute inside one database owner.

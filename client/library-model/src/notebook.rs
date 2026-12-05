//! Notebook queries and per-book annotation contents.
use crate::{BookTextMatchPage, BrowseLocation, LibraryBrowseQuery, LibraryFileTypeFilter};
use book_model::Annotation;
use serde::{Deserialize, Serialize};

pub const NOTEBOOK_ANNOTATION_PAGE_SIZE: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum NotebookSort {
    #[default]
    Recent,
    BookName,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotebookQuery {
    pub search: String,
    pub formats: Vec<LibraryFileTypeFilter>,
    pub sort: NotebookSort,
}

impl NotebookQuery {
    pub fn browse_query(&self) -> LibraryBrowseQuery {
        LibraryBrowseQuery {
            location: BrowseLocation::Notebook(self.sort),
            search: self.search.clone(),
            file_types: self.formats.clone(),
            languages: Vec::new(),
            chip_sort: Default::default(),
            book_sort: Default::default(),
            hide_finished: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotebookAnnotationPage {
    pub annotations: Vec<Annotation>,
    pub has_more: bool,
    pub offset: usize,
    pub revision: String,
}

/// The first window bundled with an outer book row, or a later row-owned read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NotebookContents {
    Annotations(NotebookAnnotationPage),
    Matches(BookTextMatchPage),
}

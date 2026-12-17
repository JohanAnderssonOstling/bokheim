//! Search annotations without opening publications or decoding the entire library.
use crate::browse::options::BrowseOptions;
use crate::stored_document;
use crate::{Database, DatabaseError};
use book_model::Annotation;
use content_address::BookId;
use library_model::{NOTEBOOK_ANNOTATION_PAGE_SIZE, NotebookAnnotationPage, NotebookQuery};
use rusqlite::params;

const MATCHES: &str = "FROM annotation n JOIN book b ON b.row_id=n.book_row_id
    JOIN library_book_presence p ON p.book_row_id=b.row_id
    WHERE n.deleted_at IS NULL AND n.is_bookmark=0 AND b.deleted_at IS NULL
    AND (?1='' OR instr(n.search_text,?1)>0 OR instr((b.search_title||' '||b.search_author),?1)>0)";

impl Database {
    /// Order books by their most recent annotation.
    pub(crate) fn notebook_book_ids(&self, options: &BrowseOptions) -> Result<Vec<i64>, DatabaseError> {
        let sql = format!("SELECT b.row_id {MATCHES} GROUP BY b.row_id ORDER BY MAX(n.created_at) DESC,b.search_title,b.row_id");
        Ok(self.connection.prepare(&sql)?.query_map(params![options.search], |row| row.get(0))?.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn notebook_annotations(&self, query: &NotebookQuery, book: BookId, offset: usize) -> Result<NotebookAnnotationPage, DatabaseError> {
        let options = BrowseOptions::from_query(&query.browse_query());
        self.notebook_annotation_page(&options, book, offset)
    }

    pub(crate) fn notebook_annotation_page(&self, options: &BrowseOptions, book: BookId, offset: usize) -> Result<NotebookAnnotationPage, DatabaseError> {
        let limit = NOTEBOOK_ANNOTATION_PAGE_SIZE;
        let sql = format!("SELECT n.body {MATCHES} AND b.content_hash=?2 ORDER BY n.created_at DESC,n.id LIMIT ?3 OFFSET ?4");
        let mut annotations = self
            .connection
            .prepare_cached(&sql)?
            .query_map(params![options.search, book, (limit + 1) as i64, offset.min(i64::MAX as usize) as i64], |row| {
                stored_document::decode::<Annotation>(&row.get::<_, Vec<u8>>(0)?).map_err(|error| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, error))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = annotations.len() > limit;
        annotations.truncate(limit);
        Ok(NotebookAnnotationPage { annotations, has_more, offset })
    }
}

#[cfg(test)]
mod tests;

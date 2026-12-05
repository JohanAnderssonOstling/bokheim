//! Search annotations without opening publications or decoding the entire library.
use crate::browse::options::BrowseOptions;
use crate::stored_document;
use crate::transactions::WriteTransaction;
use crate::{Database, DatabaseError};
use book_model::{Annotation, ReadProgress, normalize_search_text};
use content_address::BookId;
use library_model::{NOTEBOOK_ANNOTATION_PAGE_SIZE, NotebookAnnotationPage, NotebookQuery, NotebookSort};
use rusqlite::params;

pub(crate) fn project_annotation(tx: &WriteTransaction<'_>, annotation: &Annotation) -> Result<(), DatabaseError> {
    if annotation.deleted || annotation.is_bookmark() {
        tx.execute("DELETE FROM notebook_annotation WHERE id=?1", [&annotation.id])?;
    } else {
        let body = stored_document::encode(annotation)?;
        let search = normalize_search_text(&format!("{}\n{}", annotation.exact_text, annotation.note));
        let created = i64::try_from(annotation.created_at)?;
        tx.execute(
            "INSERT INTO notebook_annotation(id,book_row_id,body,search_text,created_at,toc_ordinal,progress)
            SELECT ?1,row_id,?3,?4,?5,?6,?7 FROM book WHERE content_hash=?2
            ON CONFLICT(id) DO UPDATE SET book_row_id=excluded.book_row_id,body=excluded.body,search_text=excluded.search_text,created_at=excluded.created_at,toc_ordinal=excluded.toc_ordinal,progress=excluded.progress",
            params![annotation.id, annotation.book_id, body, search, created, annotation.toc_ordinal, annotation.progress.map(ReadProgress::value)],
        )?;
    }
    Ok(())
}

const MATCHES: &str = "FROM notebook_annotation n JOIN book b ON b.row_id=n.book_row_id
    JOIN library_book_presence p ON p.book_row_id=b.row_id
    WHERE b.deleted_at IS NULL
    AND (?1=0 OR (COALESCE(b.format,1) & ?1)!=0)
    AND (?2='' OR instr(n.search_text,?2)>0 OR instr((b.search_title||' '||b.search_author),?2)>0)";

impl Database {
    /// Notebook is a browse source: selection, caching, ordering and revision
    /// validation all belong to the same prepared-result pipeline.
    pub(crate) fn notebook_book_ids(&self, options: &BrowseOptions, sort: NotebookSort) -> Result<Vec<i64>, DatabaseError> {
        let order = match sort {
            NotebookSort::Recent => "MAX(n.created_at) DESC, normalize_search_text(COALESCE(b.title,'')),b.row_id",
            NotebookSort::BookName => "normalize_search_text(COALESCE(b.title,'')),b.row_id",
        };
        let sql = format!("SELECT b.row_id {MATCHES} GROUP BY b.row_id ORDER BY {order}");
        Ok(self.connection.prepare(&sql)?.query_map(params![options.file_types, options.search], |row| row.get(0))?.collect::<Result<Vec<_>, _>>()?)
    }

    /// Annotation windows use the same revision guard as book continuations.
    pub fn notebook_annotations(&self, query: &NotebookQuery, revision: &str, book: BookId, offset: usize) -> Result<Option<NotebookAnnotationPage>, DatabaseError> {
        let browse_query = query.browse_query();
        let options = BrowseOptions::from_query(&browse_query);
        self.with_browse_result(&browse_query, Some(revision), |_, _| self.notebook_annotation_page(&options, query.sort, book, offset, revision))
    }

    pub(crate) fn notebook_annotation_page(&self, options: &BrowseOptions, sort: NotebookSort, book: BookId, mut offset: usize, revision: &str) -> Result<NotebookAnnotationPage, DatabaseError> {
        let limit = NOTEBOOK_ANNOTATION_PAGE_SIZE;
        let order = match sort {
            NotebookSort::Recent => "n.created_at DESC,n.id",
            NotebookSort::BookName => "n.toc_ordinal,n.progress,n.id",
        };
        let sql = format!("SELECT n.body {MATCHES} AND b.content_hash=?3 ORDER BY {order} LIMIT ?4 OFFSET ?5");
        let read = |offset: usize| -> Result<Vec<Annotation>, DatabaseError> {
            Ok(self
                .connection
                .prepare_cached(&sql)?
                .query_map(params![options.file_types, options.search, book, (limit + 1) as i64, offset.min(i64::MAX as usize) as i64], |row| {
                    stored_document::decode::<Annotation>(&row.get::<_, Vec<u8>>(0)?).map_err(|error| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Blob, error))
                })?
                .collect::<Result<Vec<_>, _>>()?)
        };
        let mut annotations = read(offset)?;
        if annotations.is_empty() && offset > 0 {
            // A refresh can follow deletions that shortened the book. Clamp to
            // its last window in this request, without a chain of UI retries.
            let count: i64 = self.connection.query_row(&format!("SELECT COUNT(*) {MATCHES} AND b.content_hash=?3"), params![options.file_types, options.search, book], |row| row.get(0))?;
            let count = usize::try_from(count)?;
            offset = count.saturating_sub(1) / limit * limit;
            annotations = read(offset)?;
        }
        let has_more = annotations.len() > limit;
        annotations.truncate(limit);
        Ok(NotebookAnnotationPage { annotations, has_more, offset, revision: revision.to_owned() })
    }
}

#[cfg(test)]
mod tests;

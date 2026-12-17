//! A consistent, read-only snapshot for local annotation exports.
use crate::{Database, DatabaseError};
use content_address::BookId;
use library_model::{AnnotationExportBook, AnnotationExportPlacement, DirId};
use rusqlite::{OptionalExtension, params};

impl Database {
    pub fn annotation_export_snapshot(&self) -> Result<Vec<AnnotationExportBook>, DatabaseError> {
        self.with_read_snapshot(|| {
            let books = self.annotation_export_book_ids()?;
            self.annotation_export_books_in_snapshot(&books)
        })
    }

    /// Include tombstone-only books so exports can remove deleted marks.
    pub fn annotation_export_book_ids(&self) -> Result<Vec<BookId>, DatabaseError> {
        let mut query = self.connection.prepare(
            "SELECT b.content_hash FROM book b WHERE b.deleted_at IS NULL
             AND EXISTS(SELECT 1 FROM library_book_presence p WHERE p.book_row_id=b.row_id)
             AND EXISTS(SELECT 1 FROM annotation a WHERE a.book_row_id=b.row_id AND a.is_bookmark=0) ORDER BY b.content_hash",
        )?;
        Ok(query.query_map([], |row| row.get(0))?.collect::<Result<Vec<_>, _>>()?)
    }

    /// Load annotations, metadata, and navigation for the requested books.
    pub fn annotation_export_books(&self, selected: &[BookId]) -> Result<Vec<AnnotationExportBook>, DatabaseError> {
        self.with_read_snapshot(|| self.annotation_export_books_in_snapshot(selected))
    }

    fn annotation_export_books_in_snapshot(&self, selected: &[BookId]) -> Result<Vec<AnnotationExportBook>, DatabaseError> {
        let mut query = self.connection.prepare_cached(
            "SELECT 1 FROM book b WHERE b.content_hash=?1 AND b.deleted_at IS NULL
                 AND EXISTS(SELECT 1 FROM library_book_presence p WHERE p.book_row_id=b.row_id)
                 AND EXISTS(SELECT 1 FROM annotation a WHERE a.book_row_id=b.row_id AND a.is_bookmark=0)",
        )?;
        let mut result = Vec::new();
        for &book_id in selected {
            if query.query_row([book_id], |_| Ok(())).optional()?.is_none() {
                continue;
            }
            let addition = self.book_addition_in_snapshot(book_id)?;
            let mut annotations = self.annotations(book_id)?;
            annotations.retain(|annotation| !annotation.is_bookmark());
            let rows = self
                .connection
                .prepare("SELECT bd.dir_id,bd.file_name,bd.is_downloaded FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE b.content_hash=?1 AND bd.deleted_at IS NULL ORDER BY bd.dir_id,bd.file_name")?
                .query_map(params![book_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, bool>(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut placements = Vec::new();
            for (directory, name, downloaded) in rows {
                let directory_id = DirId::parse_str(&directory)?;
                // Export paths are selected for this export; metadata-only
                // membership still has no stored local filename.
                let name = match name {
                    Some(name) => name,
                    None => crate::placements::proposed_book_file_name(&self.connection, &book_id)?,
                };
                if let Some(relative_path) = self.native_book_path(directory_id, &name)? {
                    placements.push(AnnotationExportPlacement { directory_id, relative_path: relative_path.to_string(), downloaded, local_hash: self.local_content_hash(book_id, directory_id)? });
                }
            }
            if placements.is_empty() {
                continue;
            }
            let mut metadata = addition.record.metadata;
            if metadata.title.trim().is_empty() {
                metadata.title = std::path::Path::new(&placements[0].relative_path).file_stem().and_then(|name| name.to_str()).unwrap_or("Untitled").to_owned();
            }
            let format = addition.facts.format;
            result.push(AnnotationExportBook { book_id, format, metadata, annotations, toc: addition.navigation.map(|navigation| navigation.entries).unwrap_or_default(), canonical_hash: self.canonical_content_hash(book_id)?, placements });
        }
        Ok(result)
    }
}

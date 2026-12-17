//! Catalog book cards and detail records, read by book row ID.
//! Catalog books have no reading state; external entries open their source page.
use std::collections::HashSet;

use content_address::BookId;
use library_model::{BookDetail, BrowseLocation, CardKey};
use rusqlite::{Error as SqlError, OptionalExtension};

use super::BooksSql;
use super::options::BrowseOptions;
use crate::{Database, DatabaseError};

impl Database {
    /// The hashes of the library's visible books.
    pub(super) fn library_book_hashes(&self) -> Result<HashSet<BookId>, DatabaseError> {
        let mut hashes = HashSet::new();
        self.connection.library_book_hashes(|row| {
            hashes.insert(row.get(0)?);
            Ok(())
        })?;
        Ok(hashes)
    }
}

impl Database {
    pub fn external_catalog_detail(&self, entry: CardKey) -> Result<BookDetail, DatabaseError> {
        self.catalog_book_detail(entry, true)?.ok_or_else(|| DatabaseError::from("the entry is not in the catalog"))
    }

    pub(super) fn catalog_book_detail(&self, key: CardKey, external: bool) -> Result<Option<BookDetail>, DatabaseError> {
        crate::catalog::read(|catalog| {
            let detail = catalog
                .query_row(
                    "SELECT book.row_id,book.year,CASE WHEN book.external=1 THEN book.entry_url END,description.text FROM book JOIN description ON description.row_id=book.description_id WHERE book.content_hash=?1 AND book.external=?2",
                    rusqlite::params![&key.0[..], external],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i32>>(1)?, row.get::<_, Option<String>>(2)?, description_storage::decode(row.get_ref(3)?)?)),
                )
                .optional()?;
            let Some((id, year, external_url, description)) = detail else { return Ok(None) };
            let options = BrowseOptions::default();
            let books = self.book_query(Some(catalog), &options)?;
            let card = books.load_cards(&[id])?.pop().ok_or(SqlError::QueryReturnedNoRows)?;
            let subjects = books.book_tree_paths(BrowseLocation::Catalog(0), id)?;
            Ok(Some(BookDetail {
                book: card,
                external_url,
                audiobook_chapter_count: None,
                description,
                subjects,
                year,
                source_directory_id: None,
                path: Vec::new(),
                authors: Vec::new(),
                credits: Vec::new(),
                current_entry: None,
                current_target: None,
                chapter_read_status: Default::default(),
                toc: Vec::new(),
            }))
        })
    }
}

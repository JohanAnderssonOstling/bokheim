//! The catalog's side of subject and author browsing: filters, order, cards
//! and facets queried from the catalog SQLite projection, by book row ID.
//! Catalog books have no reading state; external entries open their source page.
use std::collections::{BTreeSet, HashSet};

use content_address::BookId;
use library_model::{BookCardRow, BookDetail, BookSource, CardKey, LibraryFormatCount, LibraryLanguageCount};

use super::BooksSql;
use super::books::MatchingBooks;
use super::facets::{add_format_count, include_selected_facets};
use super::options::{BrowseOptions, file_type_of};
use super::rows::invalid_integer_column;
use crate::catalog::CatalogBook;
use crate::{Database, DatabaseError};
use rusqlite::Connection;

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

pub(super) fn matching_in(db: &Connection, candidates: &BTreeSet<i64>, held: &HashSet<BookId>, options: &BrowseOptions) -> Result<MatchingBooks, DatabaseError> {
    let mut result = MatchingBooks { books: BTreeSet::new(), downloaded: BTreeSet::new(), text_matches: BTreeSet::new(), preferred: BTreeSet::new() };
    let ids = serde_json::to_string(candidates)?;
    let held = serde_json::to_string(held)?;
    db.catalog_browse_matching(&ids, &held, options.file_types, &options.languages, &options.search, |row| {
        let id = row.get(0)?;
        result.books.insert(id);
        if !options.search.is_empty() && row.get::<_, bool>(1)? {
            result.text_matches.insert(id);
        }
        if row.get::<_, bool>(2)? {
            result.preferred.insert(id);
        }

        Ok(())
    })?;
    Ok(result)
}

/// Hydrate an already ordered selection, preserving duplicates and positions.
pub(super) fn load_cards_in(db: &Connection, ids: &[i64]) -> Result<Vec<BookCardRow>, DatabaseError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut cards = Vec::with_capacity(ids.len());
    let ids = serde_json::to_string(ids)?;
    db.catalog_browse_cards(&ids, |row| {
        let book_id: Option<BookId> = row.get(1)?;
        let key = CardKey(row.get(0)?);
        cards.push(BookCardRow {
            source: book_id.map_or(BookSource::ExternalCatalog { entry: key, downloadable: row.get(6)? }, |book_id| BookSource::Catalog { book_id }),
            title: row.get(2)?,
            subtitle: row.get(3)?,
            author: row.get(4)?,
            progress: 0.0,
            downloaded: false,
            format_category: file_type_of(row.get(5)?),
            audiobook_duration_ms: row.get::<_, Option<i64>>(7)?.map(u64::try_from).transpose().map_err(|error| invalid_integer_column(7, error.to_string()))?,
            size_bytes: None,
            format: row.get::<_, Option<i64>>(5)?.and_then(book_model::BookFormat::from_code),
            added_at: 0,
            source_directory: None,
        });
        Ok(())
    })?;
    Ok(cards)
}

fn card(book: &CatalogBook) -> BookCardRow {
    BookCardRow {
        source: book.hash.map_or(BookSource::ExternalCatalog { entry: book.key, downloadable: book.audiobook_download_url().is_some() }, |_| BookSource::Catalog { book_id: BookId::from_bytes(book.key.0) }),
        title: book.title.clone(),
        subtitle: book.subtitle.clone(),
        author: book.author.clone(),
        progress: 0.0,
        downloaded: false,
        format_category: file_type_of(Some(book.format() as i64)),
        audiobook_duration_ms: book.audiobook_duration_ms,
        size_bytes: None,
        format: Some(book.format()),
        added_at: 0,
        source_directory: None,
    }
}

/// The page of a catalog book the library does not hold: its record, with
/// nothing about reading or placement.
pub(super) fn detail(hash: &BookId) -> Result<Option<BookDetail>, DatabaseError> {
    crate::catalog::entry(CardKey::from(hash)).map(|book| book.filter(|book| book.hash.is_some()).map(|book| book_detail(&book)))
}

impl Database {
    pub fn external_catalog_detail(&self, entry: CardKey) -> Result<BookDetail, DatabaseError> {
        let book = crate::catalog::entry(entry)?.filter(|book| book.hash.is_none()).ok_or_else(|| DatabaseError::from("the entry is not in the catalog"))?;
        self.with_catalog_subjects(book_detail(&book))
    }

    /// A catalog book's detail with the subjects the catalog's subject pages
    /// list it under.
    pub(super) fn with_catalog_subjects(&self, mut detail: BookDetail) -> Result<BookDetail, DatabaseError> {
        if let Some(row) = crate::catalog::browse_row(detail.book.key())? {
            detail.subjects = self.book_subjects(super::subjects::Books::Catalog, row)?;
        }
        Ok(detail)
    }
}

fn book_detail(book: &CatalogBook) -> BookDetail {
    BookDetail {
        book: card(book),
        external_url: book.external_url.clone(),
        audiobook_chapter_count: None,
        description: book.record.description.clone(),
        subjects: Vec::new(),
        year: book.record.book.year,
        source_directory_id: None,
        path: Vec::new(),
        authors: Vec::new(),
        credits: Vec::new(),
        current_entry: None,
        current_target: None,
        chapter_read_status: Default::default(),
        toc: book.toc.clone(),
    }
}

pub(super) fn facets_in(db: &Connection, options: &BrowseOptions) -> Result<(Vec<LibraryLanguageCount>, Vec<LibraryFormatCount>), DatabaseError> {
    let mut languages = Vec::new();
    let mut formats = Vec::new();
    db.catalog_browse_languages(|row| {
        languages.push(LibraryLanguageCount { language: row.get(0)?, book_count: row.get(1)? });
        Ok(())
    })?;
    db.catalog_browse_formats(|row| {
        add_format_count(&mut formats, row.get(0)?, row.get(1)?);
        Ok(())
    })?;
    include_selected_facets(&mut languages, &mut formats, &options.languages, options.file_types);
    Ok((languages, formats))
}

include_sqlite_sql::include_sql!("src/browse/sql/catalog.sql");

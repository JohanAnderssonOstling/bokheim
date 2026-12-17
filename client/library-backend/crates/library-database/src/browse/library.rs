//! Library views: book detail.

use crate::books::toc::{TocSql, entry_title};
use crate::browse::{BrowseOptions, DetailSql, invalid_integer_column};
use crate::query_methods::{first_column, query_last};
use crate::{Database, DatabaseError, chapters_from_navigation};
use book_model::{AUTHOR_MARC_RELATOR_CODE, BookLocation, NARRATOR_MARC_RELATOR_CODE};
use content_address::BookId;
use description_storage::{Source as DescriptionSource, read as read_description};
use library_model::{BookDetail, BookDetailAuthor, BookTocEntry, CardKey};

impl Database {
    /// Everything one book's page states, in one snapshot rather than a request
    /// per panel: the card, its folder trail, its credits, its navigation, and
    /// where the reader is inside it.
    pub fn browse_book_detail(&self, book_id: &BookId) -> Result<BookDetail, DatabaseError> {
        let hash = &book_id;
        self.with_read_snapshot(|| {
            let found = query_last(
                |read| self.connection.book_detail_book(hash, read),
                |row| {
                    let chapter_count: Option<i64> = row.get(1)?;
                    let chapter_count = chapter_count.map(usize::try_from).transpose().map_err(|error| invalid_integer_column(1, error.to_string()))?;
                    Ok((row.get::<_, i64>(0)?, chapter_count, row.get::<_, Option<i32>>(2)?, row.get::<_, Option<i64>>(3)?))
                },
            )?;
            // A book the library does not hold may be in the catalog.
            let Some((id, audiobook_chapter_count, year, duration_ms)) = found else {
                return self.catalog_book_detail(CardKey::from(book_id), false)?.ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into());
            };
            let options = BrowseOptions::default();
            let books = self.book_query(None, &options)?;
            let book = books.load_cards(&[id])?.pop().ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            let subjects = books.book_tree_paths(library_model::BrowseLocation::Subject(0), id)?;

            // Empty when the book has no stored blurb.
            let description = read_description(&self.connection, DescriptionSource::Library, id)?.unwrap_or_default();

            let source_directory_id = first_column::<Option<String>>(|read| self.connection.book_detail_directory(hash, read))?.flatten();
            let path = match source_directory_id.as_deref() {
                Some(directory) => self.dir_path_components(&library_model::DirId::parse_str(directory)?)?,
                None => Vec::new(),
            };
            let path = path.into_iter().map(|component| library_model::BrowsePathSegment { id: library_model::BrowseLocation::Folder(component.id), name: component.name }).collect();

            let authors = book_storage::contributors(&self.connection, id, AUTHOR_MARC_RELATOR_CODE, false)?.into_iter().map(|credit| BookDetailAuthor { id: credit.agent_id(), name: credit.name().to_owned() }).collect();
            let credits = book_storage::contributors(&self.connection, id, NARRATOR_MARC_RELATOR_CODE, false)?
                .into_iter()
                .map(|credit| library_model::BookDetailCredit { id: credit.agent_id(), name: credit.name().to_owned(), role: credit.role_code().as_str().to_owned() })
                .collect();

            let stored_toc = first_column::<Option<Vec<u8>>>(|read| self.connection.book_toc_select(hash, read))?.flatten();
            let mut toc = stored_toc.map(|bytes| crate::stored_document::decode::<Vec<BookTocEntry>>(&bytes)).transpose()?.unwrap_or_default();
            let is_audiobook = book.format_category == library_model::LibraryFileTypeFilter::Audiobook;
            // Chapter intervals use the original stored headings, before
            // display numbering accounts for any non-chapter navigation entries.
            let chapter = if is_audiobook {
                match (self.audiobook_reading_position(book_id)?, duration_ms) {
                    (Some(position), Some(duration_ms)) => chapters_from_navigation(&toc, duration_ms.max(0) as u64).find(|chapter| position >= chapter.start_ms && position < chapter.end_ms),
                    _ => None,
                }
            } else {
                None
            };
            for (index, entry) in toc.iter_mut().enumerate() {
                if entry.target.audiobook_position().is_some() {
                    entry.title = book_model::audiobook_chapter_display_title(&entry.title, index + 1);
                }
            }

            // An audiobook's position is a time; the current entry is the chapter
            // that contains it. Other formats store the entry the reader resolved.
            let (current_entry, current_target) = if is_audiobook {
                match chapter {
                    Some(chapter) => (Some(chapter.title), Some(BookLocation::Audiobook(chapter.start_ms))),
                    None => (None, None),
                }
            } else {
                let target = first_column::<Option<Vec<u8>>>(|read| self.connection.reading_entry_select(hash, read))?.flatten();
                match target {
                    Some(target) => {
                        let target = crate::stored_document::decode(&target)?;
                        (entry_title(&toc, &target), Some(target))
                    }
                    None => (None, None),
                }
            };

            let mut chapter_read_status = self.chapter_read_status(book_id)?;
            chapter_read_status.update_parents(&toc);
            Ok(BookDetail { book, external_url: None, audiobook_chapter_count, description, subjects, year, source_directory_id, path, authors, credits, current_entry, current_target, toc, chapter_read_status })
        })
    }
}

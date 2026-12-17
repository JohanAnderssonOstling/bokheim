//! Shared language and format counts, independent of active page filters.
use super::books::BookQuery;
use super::{invalid_integer_column, options::BrowseOptions, options::file_type_of, options::file_type_query_value};
use crate::{Database, DatabaseError};
use library_model::{LibraryFileTypeFilter, LibraryFormatCount, LibraryLanguageCount};

type Counts = (Vec<LibraryLanguageCount>, Vec<LibraryFormatCount>);

impl Database {
    /// Languages on visible library books, without loading their cards or files.
    pub fn library_language_counts(&self) -> Result<Vec<LibraryLanguageCount>, DatabaseError> {
        self.book_query(None, &BrowseOptions::default())?.facets().map(|(languages, _)| languages)
    }
}

impl BookQuery<'_> {
    pub(super) fn facets(&self) -> Result<Counts, DatabaseError> {
        let mut language_counts = Vec::new();
        let mut format_counts = Vec::new();
        self.read(
            ", facet_books AS MATERIALIZED (SELECT row_id,format FROM source_books WHERE visible)
            SELECT 0 AS kind,format AS value,count(*) FROM facet_books GROUP BY format
            UNION ALL
            SELECT 1,l.language,count(DISTINCT b.row_id) FROM facet_books b
            JOIN languages l ON l.book_row_id=b.row_id GROUP BY l.language
            ORDER BY kind,value",
            // Catalog choices describe the full snapshot, including held books.
            &[(":held", &"[]")],
            |row| {
                let count = row.get::<_, i64>(2)?;
                let book_count = u32::try_from(count).map_err(|_| invalid_integer_column(2, "facet count must fit in u32"))?;
                match row.get::<_, i64>(0)? {
                    0 => add_format_count(&mut format_counts, row.get(1)?, book_count),
                    1 => language_counts.push(LibraryLanguageCount { language: row.get(1)?, book_count }),
                    _ => return Err(invalid_integer_column(0, "unknown facet kind")),
                }
                Ok(())
            },
        )?;
        include_selected_facets(&mut language_counts, &mut format_counts, &self.options.languages, self.options.file_types);
        Ok((language_counts, format_counts))
    }
}

/// Several stored formats share one filter category.
fn add_format_count(counts: &mut Vec<LibraryFormatCount>, format: Option<i64>, book_count: u32) {
    let format = file_type_of(format);
    match counts.iter_mut().find(|count| count.format == format) {
        Some(count) => count.book_count += book_count,
        None => counts.push(LibraryFormatCount { format, book_count }),
    }
}

/// Selected filters stay listed even when no book matches them. Languages
/// sort by code and formats by their filter order.
fn include_selected_facets(language_counts: &mut Vec<LibraryLanguageCount>, format_counts: &mut Vec<LibraryFormatCount>, languages: &str, file_types: i32) {
    for language in languages.trim_matches(',').split(',').filter(|language| !language.is_empty()) {
        if !language_counts.iter().any(|count| count.language == language) {
            language_counts.push(LibraryLanguageCount { language: language.to_owned(), book_count: 0 });
        }
    }
    for format in [LibraryFileTypeFilter::Book, LibraryFileTypeFilter::Pdf, LibraryFileTypeFilter::Audiobook] {
        if file_types & file_type_query_value(format) != 0 && !format_counts.iter().any(|count| count.format == format) {
            format_counts.push(LibraryFormatCount { format, book_count: 0 });
        }
    }
    language_counts.sort_by(|left, right| left.language.cmp(&right.language));
    format_counts.sort_by_key(|count| LibraryFileTypeFilter::ALL.iter().position(|format| *format == count.format));
}

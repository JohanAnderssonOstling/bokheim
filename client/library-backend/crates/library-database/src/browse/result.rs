//! One complete ordered browse result per query revision.
use super::profile::Stage;
use super::subjects::Books;
use super::{BrowseOptions, LibraryBrowseData};
use crate::{Database, DatabaseError, text_search::TextMatchPage};
use content_address::BookId;
use library_model::{BookCardRow, BrowseEntry, BrowseLocation, BrowsePathSegment, BrowseRow, BrowseSection, DirId, LibraryBrowseQuery, LibraryFormatCount, LibraryLanguageCount, NotebookContents};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem::size_of;
use std::sync::Arc;
mod cache;
mod key;
mod sources;
pub(crate) use cache::BrowseResults;
use key::{Dependencies, ResultKey};

#[derive(Clone)]
struct Item {
    book: i64,
    directory: Option<DirId>,
    text_offsets: Option<Box<[u32]>>,
}

impl From<i64> for Item {
    fn from(book: i64) -> Self {
        Self { book, directory: None, text_offsets: None }
    }
}

impl Item {
    fn card(&self, cards: &HashMap<i64, BookCardRow>) -> BookCardRow {
        let mut card = cards[&self.book].clone();
        card.source_directory = self.directory;
        card
    }
}

type Orders = HashMap<BrowseLocation, Vec<Item>>;

#[derive(Default)]
struct Metadata {
    children: Vec<BrowseRow>,
    path: Vec<BrowsePathSegment>,
    language_counts: Vec<LibraryLanguageCount>,
    format_counts: Vec<LibraryFormatCount>,
}

#[derive(Default)]
struct Selection {
    metadata: Metadata,
    containers: HashMap<BrowseLocation, Vec<BrowseRow>>,
    direct: Vec<Item>,
    section_orders: Orders,
}

pub(crate) struct BrowseResult {
    location: BrowseLocation,
    revision: String,
    options: BrowseOptions,
    metadata: Metadata,
    direct: Vec<Item>,
    containers: HashMap<BrowseLocation, Vec<BrowseRow>>,
    section_orders: Orders,
}

impl BrowseResult {
    fn prepare(db: &Database, location: BrowseLocation, options: BrowseOptions, catalog: Option<&Connection>, revision: String) -> Result<Self, DatabaseError> {
        let selection = db.prepare_browse_selection(location, &options, catalog)?;
        let Selection { metadata, containers, direct, mut section_orders } = selection;
        if matches!(location, BrowseLocation::Author(None) | BrowseLocation::CatalogAuthor(None)) && options.search.is_empty() {
            let authors = metadata
                .children
                .iter()
                .filter_map(|row| match row.id {
                    BrowseLocation::Author(Some(id)) | BrowseLocation::CatalogAuthor(Some(id)) => Some(id),
                    _ => None,
                })
                .collect::<Vec<_>>();
            for (id, books) in db.author_query(catalog, &options)?.orders(&authors)? {
                let location = if catalog.is_some() { BrowseLocation::CatalogAuthor(Some(id)) } else { BrowseLocation::Author(Some(id)) };
                section_orders.insert(location, books.into_iter().map(Item::from).collect());
            }
        }
        Ok(Self { location, revision, options, metadata, direct, containers, section_orders })
    }

    fn estimated_bytes(&self) -> usize {
        let row_bytes = |row: &BrowseRow| size_of::<BrowseRow>() + row.name.len() + row.path.as_ref().map_or(0, String::len);
        size_of::<Self>()
            + self.revision.len()
            + 2 * (self.options.search.len() + self.options.languages.len())
            + (self.section_orders.capacity() * 64 + self.section_orders.values().map(|ids| ids.capacity() * size_of::<Item>() + size_of::<Vec<Item>>()).sum::<usize>())
            + self.direct.capacity() * size_of::<Item>()
            + self.direct.iter().filter_map(|item| item.text_offsets.as_ref()).map(|offsets| offsets.len() * size_of::<u32>()).sum::<usize>()
            + self.metadata.children.iter().map(row_bytes).sum::<usize>()
            + self.metadata.path.iter().map(|segment| size_of::<BrowsePathSegment>() + segment.name.len()).sum::<usize>()
            + self.metadata.language_counts.iter().map(|count| size_of::<LibraryLanguageCount>() + count.language.len()).sum::<usize>()
            + self.metadata.format_counts.len() * size_of::<LibraryFormatCount>()
            + self.containers.capacity() * size_of::<(BrowseLocation, Vec<BrowseRow>)>()
            + self.containers.values().flatten().map(row_bytes).sum::<usize>()
    }

    fn project(&self, db: &Database, catalog: Option<&Connection>) -> Result<LibraryBrowseData, DatabaseError> {
        let mut loaded = self.direct.iter().map(|item| item.book).collect::<BTreeSet<_>>();
        loaded.extend(self.section_orders.values().flat_map(|order| order.iter().map(|item| item.book)));
        let ids = loaded.into_iter().collect::<Vec<_>>();
        let cards = ids.iter().copied().zip(db.load_result_cards(catalog, &ids)?).collect::<HashMap<_, _>>();
        let is_section = |row: &&BrowseRow| self.containers.contains_key(&row.id) || self.section_orders.contains_key(&row.id);
        let mut entries = self.metadata.children.iter().filter(|row| !is_section(row)).cloned().map(BrowseEntry::Link).collect::<Vec<_>>();
        for parent in self.metadata.children.iter().filter(is_section) {
            let order = self.section_orders.get(&parent.id);
            let nested = match order {
                Some(order) => order.iter().map(|item| BrowseEntry::Book(item.card(&cards))).collect(),
                None => self.containers[&parent.id].iter().cloned().map(BrowseEntry::Link).collect::<Vec<_>>(),
            };
            let section = BrowseSection { parent: parent.clone(), entries: nested.into() };
            entries.push(if order.is_some() { BrowseEntry::Shelf(section) } else { BrowseEntry::Container(section) });
        }
        entries.extend(self.direct.iter().map(|item| BrowseEntry::Book(item.card(&cards))));
        Ok(LibraryBrowseData {
            entries: entries.into(),
            path: self.metadata.path.clone(),
            language_counts: self.metadata.language_counts.clone(),
            format_counts: self.metadata.format_counts.clone(),
            revision: self.revision.clone(),
            ..Default::default()
        })
    }

    fn text_matches(&self, db: &Database, book: BookId, search: &str, offset: usize, limit: usize) -> Result<Option<TextMatchPage>, DatabaseError> {
        use book_model::{BookFormat, BookTextCheckpoint, BookTextLocation};
        use device_sqlite::fts5::tokens;
        use library_model::{BookTextMatch, BookTextMatchPage};
        use rusqlite::OptionalExtension;
        let source = db
            .connection
            .prepare_cached("SELECT b.row_id,b.format,i.checkpoints,i.revision FROM book b LEFT JOIN book_text_state i ON i.row_id=b.row_id WHERE b.content_hash=?1")?
            .query_row([book], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<Vec<u8>>>(2)?, row.get::<_, Option<String>>(3)?)))
            .optional()?;
        let Some((row, format, checkpoints, revision)) = source else { return Ok(None) };
        let Some(offsets) = self.direct.iter().find(|item| item.book == row).and_then(|item| item.text_offsets.as_ref()) else { return Ok(None) };
        let format = BookFormat::from_code(format).ok_or_else(|| DatabaseError::from("text search book format is missing"))?;
        let total = offsets.len();
        let offset = offset.min(total);
        let end = offset.saturating_add(limit).min(total);
        let checkpoints: Vec<BookTextCheckpoint> = checkpoints.as_deref().map(crate::stored_document::decode).transpose()?.unwrap_or_default();
        let phrase_length = tokens(&db.connection, search)?.len();
        let locations = offsets[offset..end]
            .iter()
            .map(|token| {
                let token = *token as usize;
                let start = checkpoints.partition_point(|point| point.start <= token).saturating_sub(1);
                let end = checkpoints.partition_point(|point| point.start < token + phrase_length);
                BookTextLocation { documents: checkpoints[start..end].iter().map(|point| point.document.clone()).collect(), token_offset: checkpoints.get(start).map_or(0, |point| token - point.start) }
            })
            .collect();
        Ok(Some(TextMatchPage { format, revision: revision.unwrap_or_default(), locations, page: BookTextMatchPage { matches: vec![BookTextMatch::default(); end - offset], offset, total } }))
    }
}

impl Database {
    /// Resolve complete catalog groups before importing changes library membership.
    /// Subject membership includes descendants; overlapping groups share one card.
    pub fn catalog_selection_books(&self, queries: &[LibraryBrowseQuery]) -> Result<Vec<BookCardRow>, DatabaseError> {
        crate::catalog::read_snapshot(|catalog, _| {
            self.with_browse_snapshot(|| {
                let mut books = BTreeSet::new();
                for query in queries {
                    let options = BrowseOptions::from_query(query);
                    match query.location {
                        BrowseLocation::Catalog(route) => {
                            let snapshot = self.subject_snapshot(Books::Catalog, Some(catalog), Some(&options))?;
                            if let Some(index) = snapshot.index(route) {
                                books.extend(snapshot.members(index).intersection(&snapshot.matching.books).copied());
                            }
                        }
                        BrowseLocation::CatalogAuthor(author) => {
                            let query = self.author_query(Some(catalog), &options)?;
                            books.extend(match author {
                                Some(_) => query.ordered(author)?,
                                None => query.all_ordered()?,
                            });
                        }
                        _ => return Err(DatabaseError::from("catalog selections require catalog locations")),
                    }
                }
                self.load_result_cards(Some(catalog), &books.into_iter().collect::<Vec<_>>())
            })
        })
    }

    /// Unique identities in this scope and its descendants: missing books for
    /// download, or downloaded books with a server copy for eviction.
    pub fn browse_book_ids(&self, query: &LibraryBrowseQuery, downloaded: bool) -> Result<Vec<BookId>, DatabaseError> {
        if matches!(query.location, BrowseLocation::Catalog(_) | BrowseLocation::CatalogAuthor(_)) {
            return Err(DatabaseError::from("catalog books must be imported before managing local copies"));
        }
        self.with_browse_snapshot(|| {
            let options = BrowseOptions::from_query(query);
            let mut locations = vec![query.location];
            let mut visited = HashSet::new();
            let mut books = BTreeSet::new();
            while let Some(location) = locations.pop() {
                if !visited.insert(location) {
                    continue;
                }
                let selection = self.prepare_browse_selection(location, &options, None)?;
                books.extend(selection.direct.into_iter().map(|item| item.book));
                locations.extend(selection.metadata.children.into_iter().filter(|child| if downloaded { child.downloaded_book_count > 0 } else { child.downloaded_book_count < child.book_count }).map(|child| child.id));
            }
            let ids = serde_json::to_string(&books)?;
            Ok(self
                .connection
                .prepare_cached(
                    "SELECT book.content_hash FROM json_each(?1) selected
                 JOIN book ON book.row_id=selected.value
                 JOIN library_book_presence presence ON presence.book_row_id=book.row_id
                 WHERE presence.downloaded=?2
                   AND (?2=0 OR EXISTS(SELECT 1 FROM book_transfer transfer
                                       WHERE transfer.content_hash=book.content_hash AND transfer.server_has_book))",
                )?
                .query_map(rusqlite::params![ids, downloaded], |row| row.get(0))?
                .collect::<Result<_, _>>()?)
        })
    }

    /// Resolve just the match slots requested by a book row's paginator.
    pub fn text_search_matches(&self, query: &library_model::NotebookQuery, revision: &str, book: content_address::BookId, offset: usize, limit: usize) -> Result<Option<TextMatchPage>, DatabaseError> {
        if query.search.trim().chars().take(3).count() < 3 {
            return Ok(None);
        }
        let mut browse_query = query.browse_query();
        browse_query.location = BrowseLocation::TextSearch(query.sort);
        self.with_browse_result(&browse_query, Some(revision), |result, _| result.text_matches(self, book, &query.search, offset, limit)).map(Option::flatten)
    }

    /// One snapshot contains every matching entry and every nested book row.
    pub fn browse(&self, query: &LibraryBrowseQuery) -> Result<LibraryBrowseData, DatabaseError> {
        self.with_browse_result(query, None, |result, catalog| {
            let mut data = result.project(self, catalog)?;
            if let BrowseLocation::Notebook(sort) = query.location {
                for book in data.entries.iter().filter_map(BrowseEntry::book) {
                    let Some(id) = book.library_file() else { continue };
                    let page = self.notebook_annotation_page(&result.options, sort, id, 0, &result.revision)?;
                    data.notebook.insert(id, NotebookContents::Annotations(page));
                }
            }
            Ok(data)
        })?
        .ok_or_else(|| DatabaseError::from("browse result is unavailable"))
    }

    pub(crate) fn with_browse_result<T>(&self, query: &LibraryBrowseQuery, expected: Option<&str>, read: impl FnOnce(&BrowseResult, Option<&Connection>) -> Result<T, DatabaseError>) -> Result<Option<T>, DatabaseError> {
        if matches!(query.location, BrowseLocation::TextSearch(_)) {
            if let Some(revision) = expected {
                return self.with_browse_snapshot(|| {
                    let visibility = self.connection.query_row("SELECT visibility FROM browse_revision WHERE singleton=1", [], |row| row.get(0))?;
                    let Some(result) = self.browse_results.borrow_mut().get_revision(revision, visibility) else { return Ok(None) };
                    if result.location != query.location || result.options != BrowseOptions::from_query(query) {
                        return Ok(None);
                    }
                    read(&result, None).map(Some)
                });
            }
        }
        let dependencies = Dependencies::for_location(query.location)?;
        let operation = |catalog: Option<&Connection>, generation| {
            self.with_browse_snapshot(|| {
                let key = dependencies.read_key(self, query, catalog, generation)?;
                let revision = self.browse_results.borrow().revision(&key);
                if expected.is_some_and(|expected| expected != revision) {
                    return Ok(None);
                }
                let result = self.prepared_browse_result(key, catalog, revision)?;
                read(&result, catalog).map(Some)
            })
        };
        if dependencies.catalog { crate::catalog::read_snapshot(|catalog, generation| operation(Some(catalog), generation)) } else { operation(None, 0) }
    }

    fn prepared_browse_result(&self, key: ResultKey, catalog: Option<&Connection>, revision: String) -> Result<Arc<BrowseResult>, DatabaseError> {
        let cached = self.browse_results.borrow_mut().get(&key);
        if let Some(result) = cached {
            return Ok(result);
        }
        let result = Arc::new(BrowseResult::prepare(self, key.location, key.options.clone(), catalog, revision)?);
        self.browse_results.borrow_mut().insert(key, Arc::clone(&result));
        Ok(result)
    }

    fn load_result_cards(&self, catalog: Option<&Connection>, ids: &[i64]) -> Result<Vec<BookCardRow>, DatabaseError> {
        let cards = match catalog {
            Some(catalog) => super::catalog::load_cards_in(catalog, ids)?,
            None => self.load_cards(ids)?,
        };
        if cards.len() != ids.len() {
            return Err(DatabaseError::from("browse data changed while hydrating cards"));
        }
        Ok(cards)
    }
}

#[cfg(test)]
mod tests;

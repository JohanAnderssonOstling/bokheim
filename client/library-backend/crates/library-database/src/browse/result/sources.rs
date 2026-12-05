//! Source adapters prepare identities and navigation without hydrating cards.
use super::*;
use crate::browse::{FoldersSql, parse_uuid_column};
use crate::query_methods::text_column;
use library_model::{BrowseBookSort, HomeShelf};

impl Database {
    pub(super) fn prepare_browse_selection(&self, location: BrowseLocation, options: &BrowseOptions, catalog: Option<&Connection>) -> Result<Selection, DatabaseError> {
        let mut selection = match location {
            BrowseLocation::Folder(directory) => self.prepare_folder_selection(directory, options)?,
            BrowseLocation::Home(shelf) => self.prepare_home_selection(shelf, options)?,
            BrowseLocation::Subject(route) | BrowseLocation::Catalog(route) => self.prepare_subject_selection(route, options, catalog)?,
            BrowseLocation::Author(author) | BrowseLocation::CatalogAuthor(author) => {
                let author_query = self.author_query(catalog, options)?;
                let mut metadata = Metadata::default();
                if author.is_none() {
                    let _stage = Stage::new("author heading aggregates");
                    metadata.children = author_query.headings()?;
                } else if let Some(id) = author {
                    if let Some(name) = author_query.name(id)? {
                        metadata.path.push(BrowsePathSegment { id: location, name });
                    }
                }
                let direct = if author.is_some() || !options.search.is_empty() { author_query.ordered(author)?.into_iter().map(Item::from).collect() } else { Vec::new() };
                Selection { metadata, direct, ..Default::default() }
            }
            BrowseLocation::Notebook(sort) => Selection { direct: self.notebook_book_ids(options, sort)?.into_iter().map(Item::from).collect(), ..Default::default() },
            BrowseLocation::TextSearch(sort) => Selection { direct: self.text_search_ids(options, sort)?.into_iter().map(|(book, offsets)| Item { book, directory: None, text_offsets: Some(offsets) }).collect(), ..Default::default() },
            BrowseLocation::Books => Selection { direct: self.author_query(None, options)?.all_ordered()?.into_iter().map(Item::from).collect(), ..Default::default() },
            _ => return Err(DatabaseError::from("unsupported browse result scope")),
        };
        if !matches!(location, BrowseLocation::Notebook(_) | BrowseLocation::TextSearch(_)) {
            (selection.metadata.language_counts, selection.metadata.format_counts) = match catalog {
                Some(catalog) => self.catalog_facets(catalog, options)?,
                None => self.library_facets(options)?,
            };
        }
        Ok(selection)
    }

    fn prepare_subject_selection(&self, route: i64, options: &BrowseOptions, catalog: Option<&Connection>) -> Result<Selection, DatabaseError> {
        let source = if catalog.is_some() { Books::Catalog } else { Books::Library };
        let snapshot = self.subject_snapshot(source, catalog, Some(options))?;
        let mut metadata = Metadata::default();
        let mut containers = HashMap::new();
        let mut direct = BTreeSet::new();
        if let Some(index) = snapshot.index(route) {
            metadata.children = snapshot.children(index, options, catalog.is_some());
            direct = snapshot.selected(index, !options.search.is_empty());
            if options.search.is_empty() {
                for parent in &metadata.children {
                    let (BrowseLocation::Subject(route) | BrowseLocation::Catalog(route)) = parent.id else { continue };
                    let index = snapshot.index(route).expect("listed subject belongs to the snapshot");
                    let children = snapshot.children(index, options, catalog.is_some());
                    let books = snapshot.selected(index, false);
                    if !children.is_empty() || !books.is_empty() {
                        containers.insert(parent.id, children);
                    }
                }
            }
            metadata.path = snapshot.hierarchy.path(index);
        }
        let direct = match catalog {
            Some(catalog) => self.author_query(Some(catalog), options)?.selected_ordered(&direct)?,
            None => self.ordered_books(&direct, options)?,
        }
        .into_iter()
        .map(Item::from)
        .collect();
        Ok(Selection { containers, metadata, direct, ..Default::default() })
    }

    fn prepare_home_selection(&self, shelf: Option<HomeShelf>, options: &BrowseOptions) -> Result<Selection, DatabaseError> {
        let prepared = self.home_shelves(options)?;
        let mut metadata = Metadata::default();
        let mut section_orders = Orders::new();
        let direct = match shelf {
            Some(shelf) => prepared.shelves.into_iter().find(|found| found.shelf == shelf).map(|found| found.books).unwrap_or_default(),
            None if options.search.is_empty() => {
                for found in prepared.shelves.into_iter().filter(|found| !found.books.is_empty()) {
                    let parent = BrowseRow {
                        id: BrowseLocation::Home(Some(found.shelf)),
                        name: String::new(),
                        path: None,
                        book_count: found.books.len(),
                        downloaded_book_count: found.books.iter().filter(|id| prepared.matching.downloaded.contains(id)).count(),
                        size_bytes: None,
                    };
                    metadata.children.push(parent.clone());
                    section_orders.insert(parent.id, found.books.iter().copied().map(Item::from).collect());
                }
                Vec::new()
            }
            None => {
                let mut seen = HashSet::new();
                let direct = prepared.shelves.into_iter().flat_map(|found| found.books).filter(|id| seen.insert(*id)).collect::<Vec<_>>();
                // Individual shelves already have their book order. Only a
                // merged search needs ordering across shelf boundaries.
                if options.book_sort != BrowseBookSort::DefaultOrder { self.ordered_books(&direct.iter().copied().collect(), options)? } else { direct }
            }
        };
        metadata.path = shelf.map(|shelf| BrowsePathSegment { id: BrowseLocation::Home(Some(shelf)), name: String::new() }).into_iter().collect();
        Ok(Selection { metadata, direct: direct.into_iter().map(Item::from).collect(), section_orders, ..Default::default() })
    }

    fn prepare_folder_selection(&self, directory: DirId, options: &BrowseOptions) -> Result<Selection, DatabaseError> {
        let tree = self.folder_tree(directory, options)?;
        let scope = tree.scope(options);
        let mut metadata = Metadata::default();
        metadata.children = self.folder_children(scope, &tree.counts, options)?;
        let mut placements = Vec::new();
        self.connection.folder_placements(&serde_json::to_string(scope)?, |row| {
            let directory = parse_uuid_column(text_column(row, 1)?, 1)?;
            placements.push(Item { book: row.get(0)?, directory: Some(directory), text_offsets: None });
            Ok(())
        })?;
        let candidates = placements.iter().map(|item| item.book).collect();
        let matching = self.matching_books(&candidates, options)?;
        let selected = if options.search.is_empty() { &matching.books } else { &matching.text_matches };
        let ordered = self.ordered_books(selected, options)?;
        let positions = ordered.iter().enumerate().map(|(position, &id)| (id, position)).collect::<HashMap<_, _>>();
        let mut direct = placements.into_iter().filter(|item| selected.contains(&item.book)).collect::<Vec<_>>();
        direct.sort_unstable_by_key(|item| (positions[&item.book], item.directory));
        let mut containers = HashMap::new();
        if options.search.is_empty() {
            for parent in &metadata.children {
                let Some(directory) = parent.id.folder() else { continue };
                let children = self.folder_children(&[directory], &tree.counts, options)?;
                containers.insert(parent.id, children);
            }
        }
        metadata.path = self.browse_directory_path(&directory)?;
        Ok(Selection { containers, metadata, direct, ..Default::default() })
    }
}

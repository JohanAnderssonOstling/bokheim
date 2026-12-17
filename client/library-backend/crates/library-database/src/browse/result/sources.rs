//! Source adapters prepare identities and navigation without hydrating cards.
use super::*;
use crate::browse::books::BookQuery;
use library_model::HomeShelf;

impl Database {
    pub(super) fn prepare_browse_result(&self, location: BrowseLocation, books: &BookQuery<'_>) -> Result<BrowseResult, DatabaseError> {
        let options = books.options;
        let mut result = match location {
            BrowseLocation::Folder(_) | BrowseLocation::Subject(_) | BrowseLocation::Catalog(_) => books.prepare_tree_result(location)?,
            BrowseLocation::Home(shelf) => self.prepare_home_result(shelf)?,
            BrowseLocation::Author(author) | BrowseLocation::CatalogAuthor(author) => {
                let mut result = BrowseResult::default();
                if author.is_none() {
                    let _stage = Stage::new("author heading aggregates");
                    let headings = books.author_headings()?;
                    if options.search.is_empty() {
                        let authors = headings
                            .iter()
                            .filter_map(|row| match row.id {
                                BrowseLocation::Author(id) | BrowseLocation::CatalogAuthor(id) => id,
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        let mut orders = books.author_orders(&authors)?;
                        result.groups = headings.into_iter().zip(authors).map(|(row, id)| Group::Shelf(row, orders.remove(&id).expect("requested author").into_iter().map(|book| (book, None)).collect())).collect();
                    } else {
                        result.groups = headings.into_iter().map(Group::Link).collect();
                    }
                } else if let Some(id) = author
                    && let Some(name) = books.author_name(id)?
                {
                    result.path.push(BrowsePathSegment { id: location, name });
                }
                if author.is_some() || !options.search.is_empty() {
                    result.direct = books.author_books(author)?.into_iter().map(|book| (book, None)).collect();
                }
                result
            }
            BrowseLocation::Notebook => BrowseResult { direct: self.notebook_book_ids(options)?.into_iter().map(|book| (book, None)).collect(), ..Default::default() },
            BrowseLocation::TextSearch => BrowseResult { direct: self.text_search_ids(options, None)?.into_iter().map(|(book, _)| (book, None)).collect(), ..Default::default() },
            BrowseLocation::Books => BrowseResult { direct: books.ordered()?.into_iter().map(|book| (book, None)).collect(), ..Default::default() },
            _ => return Err(DatabaseError::from("unsupported browse result scope")),
        };
        if !matches!(location, BrowseLocation::Home(_) | BrowseLocation::Notebook | BrowseLocation::TextSearch) {
            (result.language_counts, result.format_counts) = books.facets()?;
        }
        Ok(result)
    }

    fn prepare_home_result(&self, shelf: Option<HomeShelf>) -> Result<BrowseResult, DatabaseError> {
        let mut result = BrowseResult::default();
        for found in self.home_shelves()? {
            if let Some(shelf) = shelf {
                if found.shelf == shelf {
                    result.direct = found.books.into_iter().map(|(book, _)| (book, None)).collect();
                }
            } else if !found.books.is_empty() {
                let parent = BrowseRow {
                    id: BrowseLocation::Home(Some(found.shelf)),
                    name: String::new(),
                    path: None,
                    book_count: found.books.len(),
                    downloaded_book_count: found.books.iter().filter(|(_, downloaded)| *downloaded).count(),
                    size_bytes: None,
                };
                result.groups.push(Group::Shelf(parent, found.books.into_iter().map(|(book, _)| (book, None)).collect()));
            }
        }
        result.path = shelf.map(|shelf| BrowsePathSegment { id: BrowseLocation::Home(Some(shelf)), name: String::new() }).into_iter().collect();
        Ok(result)
    }
}

impl BookQuery<'_> {
    fn prepare_tree_result(&self, location: BrowseLocation) -> Result<BrowseResult, DatabaseError> {
        let options = self.options;
        let tree = self.tree(location)?;
        let groups = tree
            .children(location, options)
            .into_iter()
            .map(|parent| {
                if options.search.is_empty() {
                    let children = tree.children(parent.id, options);
                    Group::Container(parent, children)
                } else {
                    Group::Link(parent)
                }
            })
            .collect();
        let direct = self.tree_books(location, !options.search.is_empty())?;
        Ok(BrowseResult { groups, path: tree.path, direct, ..Default::default() })
    }
}

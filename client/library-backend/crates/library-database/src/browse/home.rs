//! Home browsing: the shelves of recent activity — what is being read, what
//! is finished, and what was added lately.

use crate::browse::books::MatchingBooks;
use crate::browse::{BrowseOptions, HomeSql};
use crate::{Database, DatabaseError};
use library_model::{BrowseBookSort, BrowseChipSort, HomeShelf};
use std::{cmp::Reverse, collections::HashSet};

/// How many books a shelf holds.
const SHELF_BOOK_COUNT: i32 = 20;

pub(super) struct HomeShelfBooks {
    pub(super) shelf: HomeShelf,
    pub(super) books: Vec<i64>,
}

pub(super) struct HomeShelves {
    pub(super) shelves: Vec<HomeShelfBooks>,
    pub(super) matching: MatchingBooks,
}

impl Database {
    /// Every shelf with its books in shelf order, keeping only the books that
    /// pass the page's filters. A shelf with nothing left is still listed; it
    /// is the rows that leave it out.
    pub(super) fn home_shelves(&self, options: &BrowseOptions) -> Result<HomeShelves, DatabaseError> {
        // The most recently read books: up to a shelf's worth still in
        // progress, then up to a shelf's worth finished, each with whether it
        // is finished.
        let mut read = Vec::new();
        self.connection.recently_read_books(SHELF_BOOK_COUNT, f64::from(library_model::FINISHED_PROGRESS_THRESHOLD), |row| {
            read.push((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?));
            Ok(())
        })?;
        let mut added = Vec::new();
        self.connection.recently_added_books(SHELF_BOOK_COUNT, |row| {
            added.push(row.get::<_, i64>(0)?);
            Ok(())
        })?;
        // A book the reader has opened is recently added as well, and saying so
        // twice on one screen wastes the shelf that exists to surface what they
        // have not seen yet.
        let opened = read.iter().map(|(book, _)| *book).collect::<HashSet<_>>();
        added.retain(|book| !opened.contains(book));

        let candidates = read.iter().map(|(book, _)| *book).chain(added.iter().copied()).collect();
        let matching = self.matching_books(&candidates, options)?;
        let passes = |book: &i64| matching.books.contains(book) && (options.search.is_empty() || matching.text_matches.contains(book));
        let shelf = |finished: bool| read.iter().filter(|(book, done)| *done == finished && passes(book)).map(|(book, _)| *book).collect::<Vec<_>>();
        let mut shelves = vec![
            HomeShelfBooks { shelf: HomeShelf::RecentlyRead, books: shelf(false) },
            HomeShelfBooks { shelf: HomeShelf::Finished, books: shelf(true) },
            HomeShelfBooks { shelf: HomeShelf::RecentlyAdded, books: added.into_iter().filter(|book| passes(book)).collect() },
        ];
        if options.book_sort != BrowseBookSort::DefaultOrder {
            for shelf in &mut shelves {
                shelf.books = self.ordered_books(&shelf.books.iter().copied().collect(), options)?;
            }
        }
        if options.chip_sort != BrowseChipSort::DefaultOrder {
            shelves.sort_by_key(|shelf| match shelf.shelf {
                HomeShelf::Finished => 0,
                HomeShelf::RecentlyAdded => 1,
                HomeShelf::RecentlyRead => 2,
            });
            match options.chip_sort {
                BrowseChipSort::TitleDescending => shelves.reverse(),
                BrowseChipSort::BookCount => shelves.sort_by_key(|shelf| Reverse(shelf.books.len())),
                _ => {}
            }
        }
        Ok(HomeShelves { shelves, matching })
    }
}

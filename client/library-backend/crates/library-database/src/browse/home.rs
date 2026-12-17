//! Home shelves follow recent reading and additions without browse filters.
use crate::browse::HomeSql;
use crate::{Database, DatabaseError};
use library_model::HomeShelf;
use std::collections::HashSet;

const SHELF_BOOK_COUNT: i32 = 20;

pub(super) struct HomeShelfBooks {
    pub(super) shelf: HomeShelf,
    pub(super) books: Vec<(i64, bool)>,
}

impl Database {
    pub(super) fn home_shelves(&self) -> Result<Vec<HomeShelfBooks>, DatabaseError> {
        let mut shelves = Vec::new();
        for (shelf, finished) in [(HomeShelf::RecentlyRead, false), (HomeShelf::Finished, true)] {
            let mut books = Vec::new();
            self.connection.recently_read_books(SHELF_BOOK_COUNT, f64::from(library_model::FINISHED_PROGRESS_THRESHOLD), finished, |row| {
                books.push((row.get(0)?, row.get(1)?));
                Ok(())
            })?;
            shelves.push(HomeShelfBooks { shelf, books });
        }
        // Keep the recently added shelf for books absent from the reading shelves.
        let opened = shelves.iter().flat_map(|shelf| shelf.books.iter().map(|&(book, _)| book)).collect::<HashSet<_>>();
        let mut books = Vec::new();
        self.connection.recently_added_books(SHELF_BOOK_COUNT, |row| {
            let book = row.get(0)?;
            if !opened.contains(&book) {
                books.push((book, row.get(1)?));
            }
            Ok(())
        })?;
        shelves.push(HomeShelfBooks { shelf: HomeShelf::RecentlyAdded, books });
        Ok(shelves)
    }
}

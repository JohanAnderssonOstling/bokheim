//! Search indexing shares library lifecycle events and the existing CPU host.
use crate::asset_store::AssetStore;
use crate::database::LibraryDatabase;
use crate::library::LibraryHandle;
use crate::{BookId, LibraryError, executor};
use book_access::BoxedBookReader;
use cpu_contract::{CpuHost, IndexText, TextMatches, as_cpu_reader, submit_book};
use library_database::Database;
use library_database::text_search::{TextIndexBook, TextMatchPage};
use library_model::{BookTextMatchPage, NotebookQuery};

/// Retry opening when a directory move changed the selected paths. CPU work
/// and archive creation do not hold the global mutation worker.
async fn open_reader(database: &LibraryDatabase, storage: &AssetStore, book: BookId) -> Result<Option<BoxedBookReader>, LibraryError> {
    let mut paths = database.query(move |database| database.book_paths(&book)).await?;
    loop {
        let reader = storage.open_book_reader(paths.clone()).await;
        if matches!(reader, Ok(Some(_))) {
            return Ok(reader?);
        }
        let current = database.query(move |database| database.book_paths(&book)).await?;
        if current == paths {
            return Ok(reader?);
        }
        paths = current;
    }
}

pub(in crate::library) async fn index_book(database: &LibraryDatabase, storage: &AssetStore, cpu: &dyn CpuHost, book: TextIndexBook) -> Result<(), LibraryError> {
    let hash = book.book;
    let Some(reader) = open_reader(database, storage, hash).await? else { return Ok(()) };
    let index = submit_book(cpu, IndexText { format: book.format }, as_cpu_reader(reader)).await?;
    let apply = executor::run_blocking(move || Database::prepare_book_text(book, index)).await??;
    database.run(apply).await?;
    Ok(())
}

pub(super) async fn resolve_matches(database: &LibraryDatabase, storage: &AssetStore, cpu: &dyn CpuHost, book: BookId, search: String, prepared: Option<TextMatchPage>) -> Result<Option<BookTextMatchPage>, LibraryError> {
    let Some(mut prepared) = prepared else { return Ok(None) };
    if prepared.locations.iter().any(|location| !location.documents.is_empty()) {
        let reader = open_reader(database, storage, book).await?;
        if let Some(reader) = reader {
            prepared.page.matches = submit_book(cpu, TextMatches { format: prepared.format, locations: prepared.locations, query: search }, as_cpu_reader(reader)).await?;
        } else {
            let owned_revision = prepared.revision.to_owned();
            database.run(move |database| database.remove_text_match(book, &owned_revision)).await?;
        }
    }
    Ok(Some(prepared.page))
}

impl LibraryHandle {
    pub async fn text_search_matches(&self, query: NotebookQuery, book: BookId, offset: usize, limit: usize) -> Result<Option<BookTextMatchPage>, LibraryError> {
        executor::with_io_context(async {
            let library = &self.owner.resources;
            let database = &library.database;
            let owned_query = query.clone();
            let prepared = database.query(move |database| database.text_search_matches(&owned_query, book, offset, limit)).await?;
            resolve_matches(database, &library.storage, &*library.cpu, book, query.search, prepared).await
        })
        .await
    }
}

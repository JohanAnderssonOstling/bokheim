//! Search indexing shares library lifecycle events and the existing CPU host.
use crate::asset_store::AssetStore;
use crate::library::LibraryHandle;
use crate::{BookId, LibraryError};
use cpu_contract::{CpuHost, IndexText, TextMatches, as_cpu_reader, submit_book};
use library_database::DatabaseClient;
use library_database::text_search::{TextIndexBook, TextMatchPage};
use library_model::{BookTextMatchPage, NotebookQuery};

pub(in crate::library) async fn index_book(database: &DatabaseClient, storage: &AssetStore, cpu: &dyn CpuHost, book: TextIndexBook) -> Result<(), LibraryError> {
    let hash = book.book;
    let paths = database.run(move |database| database.book_paths(&hash)).await?;
    let Some(reader) = storage.open_book_reader(&hash, paths).await? else { return Ok(()) };
    let index = submit_book(cpu, IndexText { format: book.format }, as_cpu_reader(reader)).await?;
    database.run(move |database| database.store_book_text(book, index)).await?;
    Ok(())
}

pub(super) async fn resolve_matches(database: &DatabaseClient, storage: &AssetStore, cpu: &dyn CpuHost, book: BookId, search: String, prepared: Option<TextMatchPage>) -> Result<Option<BookTextMatchPage>, LibraryError> {
    let Some(mut prepared) = prepared else { return Ok(None) };
    if prepared.locations.iter().any(|location| !location.documents.is_empty()) {
        // Keep paths and opening the reader together, then release the gate
        // before matching text on the CPU host.
        let reader = {
            let _publication = storage.lock_publication().await;
            let paths = database.run(move |database| database.book_paths(&book)).await?;
            storage.open_book_reader(&book, paths).await?
        };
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
    pub async fn text_search_matches(&self, query: NotebookQuery, revision: String, book: BookId, offset: usize, limit: usize) -> Result<Option<BookTextMatchPage>, LibraryError> {
        self.run_io(async {
            let library = &self.owner.resources;
            let database = &library.database;
            let owned_query = query.clone();
            let prepared = database.run(move |database| database.text_search_matches(&owned_query, &revision, book, offset, limit)).await?;
            resolve_matches(database, &library.storage, &*library.cpu, book, query.search, prepared).await
        })
        .await
    }
}

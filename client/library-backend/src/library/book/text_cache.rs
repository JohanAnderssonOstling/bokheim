//! Reader opening and device-local reuse of immutable prepared text.

use super::{DocumentBook, DocumentFormat, ReaderBook, ReaderOpening, ResolvedBook};
use crate::library::{LibraryHandle, downloads::persistent_download_state};
use crate::{BookId, DownloadState, LibraryError, executor};
use book_content::{Book, BookResources, PreparedText, ReadingBook};
use content_address::ContentHash;
#[cfg(not(target_arch = "wasm32"))]
use futures_util::TryFutureExt;
use futures_util::io::AsyncReadExt;
use library_files::AssetStore;
use operation_failure::{Classified, Failure};
use std::{future::Future, io, sync::Arc};

impl LibraryHandle {
    /// Resolve the identity, prepare content and capture resume state for one opening.
    /// The caller schedules document preparation on its CPU executor.
    pub async fn open_reader<E: Into<LibraryError>, F: Future<Output = Result<ReadingBook, E>>>(&self, book: BookId, prepare: impl FnOnce(DocumentBook) -> F) -> Result<ReaderOpening, LibraryError> {
        let book_id = book;
        let content = self.reader_content(book_id, prepare).await?;
        let position = self
            .database()
            .query(move |database| database.reading_position(&book_id))
            .await
            .unwrap_or_else(|error| {
                log::warn!("could not load reading position; opening at the beginning: {error}");
                None
            });
        Ok(ReaderOpening { book_id, content, position })
    }

    /// The caller schedules container preparation on its CPU executor.
    /// Cache policy and resource ownership stay within the library.
    async fn reader_content<E: Into<LibraryError>, F: Future<Output = Result<ReadingBook, E>>>(&self, book: BookId, prepare: impl FnOnce(DocumentBook) -> F) -> Result<ReaderBook, LibraryError> {
        let cache = match self.text_cache(book).await {
            Ok(cache) => cache,
            Err(error) => {
                log::warn!("could not look up prepared text cache: {error}");
                None
            }
        };
        if let Some((storage, checksum)) = &cache {
            match executor::with_io_context(storage.read_text_cache(*checksum, |reader| PreparedText::read_cache(reader))).await {
                Ok(Some(text)) => return Ok(ReaderBook::Text(Arc::new(text.with_resources(self.book_resources(book, *checksum))))),
                Ok(None) => {}
                Err(error) => log::warn!("could not restore prepared text cache: {error}"),
            }
        }
        match self.resolve_book(book).await? {
            ResolvedBook::Pdf(book) => Ok(ReaderBook::Pdf(book)),
            ResolvedBook::Audiobook(book) => Ok(ReaderBook::Audiobook(book)),
            ResolvedBook::Document(document) => match document.format {
                DocumentFormat::Comic => Ok(ReaderBook::Comic(document)),
                DocumentFormat::Text(_) => {
                    let remote = document.is_remote();
                    let reading = Arc::new(prepare(document).await.map_err(Into::into)?);
                    if let Some((storage, checksum)) = cache.filter(|_| remote) {
                        let reading = reading.clone();
                        if let Err(error) = executor::with_io_context(storage.write_text_cache(checksum, move |writer| reading.text.write_cache(writer))).await {
                            log::warn!("could not publish prepared text cache: {error}");
                        }
                    }
                    Ok(ReaderBook::Text(reading))
                }
            },
        }
    }

    // Local files use normal opening so their revisions cannot be hidden by
    // cached text from the immutable remote copy.
    fn text_cache(&self, book: BookId) -> impl Future<Output = Result<Option<(AssetStore, ContentHash)>, LibraryError>> + '_ {
        executor::with_io_context(async move {
            let storage = self.storage().await?;
            let (info, checksum) = self.database().query(move |database| Ok((database.local_book_info(&book)?, database.canonical_content_hash(book)?))).await?;
            if !matches!(DocumentFormat::try_from(info.format), Ok(DocumentFormat::Text(_))) || matches!(persistent_download_state(self.database(), &storage, book).await?, DownloadState::Downloaded) {
                return Ok(None);
            }
            Ok(checksum.map(|checksum| (storage.clone(), checksum)))
        })
    }

    fn book_resources(&self, book: BookId, checksum: ContentHash) -> BookResources {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let library = self.clone();
            BookResources::deferred(move || executor::with_io_context(library.clone().resource_book(book, checksum)).map_err(io::Error::other))
        }
        #[cfg(target_arch = "wasm32")]
        {
            // Opening stays on the owning event loop; the resulting resource
            // owner can serve requests from the image loader's workers.
            let service = client_platform_runtime::executor::local_service_on_current_thread(self.clone());
            BookResources::deferred(move || {
                let service = service.clone();
                async move { service.call(move |library| library.resource_book(book, checksum)).await.map_err(io::Error::other)?.map_err(io::Error::other) }
            })
        }
    }

    /// Open metadata without EPUB text prefetch: text is already available.
    async fn resource_book(self, book: BookId, checksum: ContentHash) -> Result<Book, LibraryError> {
        let storage = self.storage().await?;
        let info = self.database().query(move |database| database.local_book_info(&book)).await?;
        let DocumentFormat::Text(format) = DocumentFormat::try_from(info.format)? else {
            return Err(LibraryError::from("cached text requires a text book"));
        };
        let downloaded = matches!(persistent_download_state(self.database(), &storage, book).await?, DownloadState::Downloaded);
        drop(storage);
        if downloaded {
            let content = self.resolve_book(book).await?.into_document()?;
            // A download may arrive after cached text opened. Pin and compare
            // that source before combining its resources with the cached text.
            if !content.is_remote() {
                let mut reader = content.source.reader();
                let mut hasher = blake3::Hasher::new();
                let mut buffer = vec![0_u8; 64 * 1024];
                loop {
                    let count = reader.read(&mut buffer).await?;
                    if count == 0 {
                        break;
                    }
                    hasher.update(&buffer[..count]);
                }
                if ContentHash::from(hasher.finalize()) == checksum {
                    return Book::open(format, move || content.source.reader()).await.map_err(LibraryError::from);
                }
            }
        }
        if self.database().query(move |database| database.canonical_content_hash(book)).await? != Some(checksum) {
            return Err(LibraryError::from("cached text no longer matches the remote book"));
        }
        let source = self.remote_document_source(book, DocumentFormat::Text(format), false).await?;
        Book::open(format, move || source.reader()).await.map_err(LibraryError::from)
    }
}

impl DocumentBook {
    pub async fn prepare_reading(self) -> Result<ReadingBook, BookPreparationError> {
        let DocumentFormat::Text(format) = self.format else { return Err(BookPreparationError::InvalidFormat) };
        let book = Book::open(format, move || self.source.reader()).await.map_err(BookPreparationError::Container)?;
        book.prepare_reading().await.map_err(BookPreparationError::Content)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BookPreparationError {
    #[error("expected a text book")]
    InvalidFormat,
    #[error("could not open the book container: {0}")]
    Container(#[source] io::Error),
    #[error("could not prepare the book content: {0}")]
    Content(#[source] io::Error),
}
impl Classified for BookPreparationError {
    fn failure(&self) -> Option<Failure> {
        match self {
            Self::InvalidFormat => None,
            Self::Container(error) => error.failure().or(Some(Failure::InvalidBookContainer)),
            Self::Content(error) => error.failure().or(Some(Failure::InvalidBookContent)),
        }
    }
}

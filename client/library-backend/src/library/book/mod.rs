//! Book opening, reader access, annotations, and reading state.
//!
//! Hosts provide local readers and supported
//! streaming mechanisms; metadata selection and remote access are common.

use crate::BookId;
use crate::BoxedBookReader;
use crate::LibraryError;
use crate::library::LibraryHandle;
use book_access::{AsyncBookSource, SparseBookSource};
use book_content::{BookFormat as TextBookFormat, ReadingBook};
use book_model::{BookFormat, PdfReaderMetadata, BookLocation};
use library_database::LocalBookInfo;
use library_files::AssetStore;
#[cfg(not(target_arch = "wasm32"))]
use remote_book_access::RemoteBookAccess;
use remote_book_access::{describe_archive, describe_remote_file};
use std::sync::Arc;

mod annotations;
mod progress;
pub(super) mod reading;
mod reads;
mod text_cache;
pub use text_cache::BookPreparationError;

#[cfg(target_arch = "wasm32")]
pub(crate) mod browser;

#[cfg(not(target_arch = "wasm32"))]
#[path = "native.rs"]
mod host;
#[cfg(target_arch = "wasm32")]
#[path = "web.rs"]
mod host;
pub use host::AudiobookBook;

/// Content ready for its format-specific reader. Text owns its prepared
/// documents and resource access regardless of how it was opened.
pub enum ReaderBook {
    Text(Arc<ReadingBook>),
    Comic(DocumentBook),
    Pdf(PdfBook),
    Audiobook(AudiobookBook),
}

/// A reader opening owns its canonical identity, prepared content and resume state.
pub struct ReaderOpening {
    pub book_id: BookId,
    pub content: ReaderBook,
    /// Unavailable resume state opens at the beginning.
    pub position: Option<BookLocation>,
}

/// Audio resources and durable state selected together for one playback opening.
pub struct PlaybackOpening {
    pub content: AudiobookBook,
    pub position_ms: u64,
    pub metadata: Option<library_model::PlaybackMetadata>,
    pub track: Option<book_model::AudiobookTrack>,
}

/// Opening a document and opening audio produce different usable resources.
pub enum ResolvedBook {
    Document(DocumentBook),
    Pdf(PdfBook),
    Audiobook(AudiobookBook),
}
impl ResolvedBook {
    pub fn into_document(self) -> Result<DocumentBook, String> {
        match self {
            Self::Document(book) => Ok(book),
            Self::Pdf(_) | Self::Audiobook(_) => Err("expected a text or comic document".into()),
        }
    }
}

/// Formats whose content can be supplied by either kind of document source.
/// PDF and audio have their own resource types and cannot enter this set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentFormat {
    Text(TextBookFormat),
    Comic,
}

impl TryFrom<BookFormat> for DocumentFormat {
    type Error = LibraryError;

    fn try_from(format: BookFormat) -> Result<Self, Self::Error> {
        match format {
            BookFormat::Epub => Ok(Self::Text(TextBookFormat::Epub)),
            BookFormat::Mobi => Ok(Self::Text(TextBookFormat::Mobi)),
            BookFormat::Fb2 => Ok(Self::Text(TextBookFormat::Fb2)),
            BookFormat::Cbz => Ok(Self::Comic),
            BookFormat::Pdf | BookFormat::M4b | BookFormat::Mp3Folder => Err(LibraryError::from("expected a text or comic document format")),
        }
    }
}

/// The seekable PDF input and the metadata pinned to that same file revision.
pub struct PdfBook {
    pub reader: BoxedBookReader,
    pub metadata: Option<PdfReaderMetadata>,
}

pub struct DocumentBook {
    pub format: DocumentFormat,
    pub source: AsyncBookSource,
    remote: bool,
}

impl DocumentBook {
    pub fn from_async_source(format: DocumentFormat, source: AsyncBookSource) -> Self {
        Self { format, source, remote: false }
    }

    pub fn from_remote_source(format: DocumentFormat, source: AsyncBookSource) -> Self {
        Self { format, source, remote: true }
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }
}

impl LibraryHandle {
    /// Open one remote source; cached text needs its resources without text prefetch.
    async fn remote_document_source(&self, hash: BookId, format: DocumentFormat, prefetch: bool) -> Result<AsyncBookSource, LibraryError> {
        let library = &self.owner.resources;
        let archive = matches!(format, DocumentFormat::Text(TextBookFormat::Epub) | DocumentFormat::Comic);
        let (source, seed) = if archive { describe_archive(&library.http_client, &library.account, library.id, hash).await? } else { describe_remote_file(&library.http_client, &library.account, library.id, hash).await? };
        let length = source.length;
        #[cfg(not(target_arch = "wasm32"))]
        let access = RemoteBookAccess::new(library.http_client.clone(), library.account.clone(), library.id, source);
        if archive {
            let offset = length.checked_sub(seed.len() as u64).ok_or_else(|| std::io::Error::other("invalid ZIP tail"))?;
            #[cfg(not(target_arch = "wasm32"))]
            let sparse = {
                let sparse = SparseBookSource::remote(length, offset, seed, access.clone().fetch())?;
                if prefetch { sparse.with_remote_prefetch(access.batch_fetch())? } else { sparse }
            };
            #[cfg(target_arch = "wasm32")]
            let sparse = {
                let sparse = SparseBookSource::browser(length, offset, seed, host::range_fetch(self.clone(), source.clone()))?;
                if prefetch { sparse.with_browser_prefetch(host::batch_fetch(self.clone(), source)) } else { sparse }
            };
            if prefetch && format == DocumentFormat::Text(TextBookFormat::Epub) {
                return book_access::prepare_epub(sparse).await.map_err(LibraryError::from);
            }
            return Ok(sparse.into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let source = AsyncBookSource::remote(length, seed, access.fetch())?;
        #[cfg(target_arch = "wasm32")]
        let source = AsyncBookSource::browser(length, seed, host::range_fetch(self.clone(), source))?;
        Ok(source)
    }

    pub(crate) async fn prepare_book_for_reader(&self, storage: &AssetStore, hash: BookId) -> Result<ResolvedBook, LibraryError> {
        let resources = &self.owner.resources;
        let info = resources.database.query(move |database| database.local_book_info(&hash)).await?;
        #[cfg(not(target_arch = "wasm32"))]
        let library = &**resources;
        #[cfg(target_arch = "wasm32")]
        let library = self;
        if let Some(book) = host::local(library, storage, hash, &info).await? {
            return Ok(book);
        }

        resources.account.require_session().await.map_err(|error| LibraryError::from(operation_failure::OperationError::classified(operation_failure::Failure::SignInRequired, error.to_string())))?;

        host::remote(self, storage, hash, &info).await
    }
}

#[cfg(target_arch = "wasm32")]
pub mod web_reader;

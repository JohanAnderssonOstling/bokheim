//! Reader preparation, book identity, playback metadata, and thumbnail access.

use crate::asset_store::AssetStore;
use crate::executor::BackendFuture;
use crate::library::LibraryHandle;
use crate::{BookId, LibraryError, ThumbnailResolution};
use futures_util::TryFutureExt;
use library_model::{BlobKind, BookSource};
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{AudiobookBook, PlaybackOpening, ResolvedBook};

impl LibraryHandle {
    pub fn book_format(&self, book_id: BookId) -> impl BackendFuture<Result<Option<book_model::BookFormat>, LibraryError>> + use<> {
        self.database().local(move |database| database.book_format(&book_id)).map_err(LibraryError::from)
    }

    /// Select the resume position, cached metadata and native MP3 track before opening audio.
    pub async fn open_playback(&self, book_id: BookId, requested_position: Option<u64>, resolved: Option<AudiobookBook>) -> Result<PlaybackOpening, LibraryError> {
        let (saved_position, metadata) = self
            .database()
            .run(move |database| {
                let position = database.reading_position(&book_id)?;
                let metadata = if cfg!(target_arch = "wasm32") {
                    None
                } else {
                    catch_unwind(AssertUnwindSafe(|| database.audiobook_playback_metadata(&book_id)))
                        .unwrap_or_else(|_| {
                            log::warn!("cached audiobook metadata lookup panicked");
                            Ok(None)
                        })
                        .unwrap_or_else(|error| {
                            log::warn!("cached audiobook metadata unavailable: {error}");
                            None
                        })
                };
                Ok((position, metadata))
            })
            .await?;
        let position_ms = requested_position.or_else(|| saved_position.as_ref().and_then(book_model::BookLocation::audiobook_position)).unwrap_or(0);
        let track = metadata.as_ref().filter(|metadata| metadata.format == book_model::BookFormat::Mp3Folder).and_then(|metadata| {
            metadata
                .tracks
                .iter()
                .enumerate()
                .find(|(_, track)| position_ms >= track.start_ms && position_ms < track.end_ms)
                .or_else(|| metadata.tracks.last().map(|track| (metadata.tracks.len() - 1, track)))
                .map(|(index, track)| (index, track.clone()))
        });
        #[cfg(not(target_arch = "wasm32"))]
        let resolved = if let Some((index, _)) = &track { Some(self.resolve_audiobook_track(book_id, *index).await?) } else { resolved };
        let content = match resolved {
            Some(book) => book,
            None => match self.resolve_book(book_id).await? {
                ResolvedBook::Audiobook(book) => book,
                _ => return Err(LibraryError::from("expected an audiobook")),
            },
        };
        Ok(PlaybackOpening { content, position_ms, metadata, track: track.map(|(_, track)| track) })
    }

    /// Select stored library thumbnails or external catalog art for this source.
    pub async fn book_source_cover(self, source: BookSource, resolution: ThumbnailResolution) -> Result<Option<Vec<u8>>, LibraryError> {
        match source {
            BookSource::Library { book_id } | BookSource::Catalog { book_id } => self.thumbnail(book_id, resolution).await,
            BookSource::ExternalCatalog { entry, .. } => {
                self.run_io(async {
                    Ok(match resolution {
                        ThumbnailResolution::HighDensity => library_catalog::external_cover(entry, true).await,
                        ThumbnailResolution::Browse | ThumbnailResolution::CardHighDensity => library_catalog::card_cover(entry, resolution.width()).await,
                    })
                })
                .await
            }
        }
    }

    pub async fn thumbnail(&self, book_id: BookId, resolution: ThumbnailResolution) -> Result<Option<Vec<u8>>, LibraryError> {
        self.run_io(async {
            let storage = self.storage().await?;
            thumbnail(&storage, book_id, resolution).await
        })
        .await
    }

    pub async fn resolve_book(&self, book_id: BookId) -> Result<ResolvedBook, LibraryError> {
        let opening = async {
            let storage = self.storage().await?;
            self.prepare_book_for_reader(&storage, book_id).await
        };
        #[cfg(target_arch = "wasm32")]
        let opening = async {
            crate::executor::timeout(std::time::Duration::from_secs(65), opening)
                .await
                .map_err(|_| LibraryError::from(operation_failure::OperationError::classified(operation_failure::Failure::TimedOut, "opening the book source timed out")))?
        };
        self.run_io(opening).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn resolve_audiobook_track(&self, book_id: BookId, index: usize) -> Result<AudiobookBook, LibraryError> {
        self.run_io(async {
            let library = &self.owner.resources;
            let storage = self.storage().await?;
            library.prepare_audiobook_track(&storage, book_id, index).await
        })
        .await
    }
}

pub(in crate::library) async fn thumbnail(assets: &AssetStore, book_id: BookId, resolution: ThumbnailResolution) -> Result<Option<Vec<u8>>, LibraryError> {
    if matches!(resolution, ThumbnailResolution::Browse | ThumbnailResolution::CardHighDensity) {
        if let Some(bytes) = assets.read_named(library_files::asset_store::thumbnail_variant_name(&book_id, resolution.width())).await? {
            return Ok(Some(bytes));
        }
    }
    // Existing libraries may only have the hash-addressed master. Load it
    // directly rather than hiding the cover until a card variant is rebuilt.
    if let Some(bytes) = assets.read_bytes(BlobKind::Thumbnail, &book_id).await? {
        return Ok(Some(bytes));
    }

    // The origin also addresses cover images directly by hash.
    Ok(match resolution {
        ThumbnailResolution::HighDensity => library_catalog::cover(book_id, true).await,
        ThumbnailResolution::Browse | ThumbnailResolution::CardHighDensity => library_catalog::card_cover(library_model::CardKey::from(book_id), resolution.width()).await,
    })
}

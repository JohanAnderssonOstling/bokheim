//! Generate and publish local thumbnails within the caller's processing flow.

use crate::LibraryError;
use crate::library::LibraryResources;
use book_model::BookFormat;
use content_address::BookId;
use cpu_contract::{as_cpu_reader, cover};
use library_model::{BlobKind, LibraryUpdate};
use operation_failure::Classified;
use std::io::SeekFrom;

impl LibraryResources {
    /// Generate and acknowledge artwork, leaving missing sources for discovery
    /// and failed work pending for the next batch.
    pub async fn run_thumbnail_job(&self, hash: BookId) -> Result<(), LibraryError> {
        let result = async {
            let source = self
                .database
                .run(move |db| {
                    if db.thumbnail_work_state(&hash)?.as_deref() != Some("pending") {
                        return Ok(None);
                    }
                    let Some(format) = db.thumbnail_book_format(hash)? else { return Ok(None) };
                    if db.server_has_cover(&hash)? {
                        db.discard_thumbnail_work(&hash)?;
                        return Ok(None);
                    }
                    Ok(Some((format, db.book_paths(&hash)?)))
                })
                .await?;
            let Some((format, paths)) = source else { return Ok(()) };
            let cached = self.storage.read_bytes(BlobKind::Thumbnail, &hash).await?;
            let mut versions = match cached.as_ref() {
                Some(bytes) => cover(&*self.cpu, bytes.clone()).await.ok(),
                None => None,
            };
            let invalid_source = versions.is_none();
            let mut empty_source = false;
            if versions.is_none() {
                // The lease protects opening a stable reader without taking the
                // library publication gate.
                let (mut reader, sidecar) = {
                    let _lease = self.storage.lease_book(&hash).await?;
                    let Some(reader) = self.storage.open_book_reader(&hash, paths.clone()).await? else { return Ok(()) };
                    let sidecar = if format == BookFormat::M4b { self.storage.m4b_sidecar_cover(paths).await? } else { None };
                    (reader, sidecar)
                };
                if let Some(bytes) = sidecar {
                    versions = cover(&*self.cpu, bytes).await.ok();
                }
                if versions.is_none() {
                    empty_source = reader.seek(SeekFrom::End(0))? == 0;
                    if !empty_source {
                        reader.seek(SeekFrom::Start(0))?;
                        versions = self.cpu.generate_thumbnail(format.canonical_extension().to_owned(), as_cpu_reader(reader)).await?;
                    }
                }
            }
            if let Some(versions) = versions.as_ref() {
                self.storage.write_generated_thumbnail(&hash, versions).await?;
            }
            if invalid_source && !empty_source {
                if let Some(bytes) = cached.as_ref() {
                    self.storage.discard_invalid_thumbnail_source(&hash, bytes).await?;
                }
            }
            let _publication = self.storage.lock_publication().await;
            if self.events.is_closed() {
                return Ok(());
            }
            let has_cover = versions.is_some();
            let completed = self
                .database
                .run(move |database| {
                    if database.thumbnail_book_format(hash)?.is_none() || database.thumbnail_work_state(&hash)?.as_deref() != Some("pending") {
                        return Ok(false);
                    }
                    if empty_source {
                        database.discard_thumbnail_work(&hash)?;
                    } else {
                        database.complete_thumbnail_work(&hash, has_cover)?;
                    }
                    Ok(true)
                })
                .await?;
            if completed && has_cover {
                self.events.cover_changed(hash);
            }
            Ok::<_, LibraryError>(())
        }
        .await;
        if let Err(error) = result {
            log::warn!("thumbnail recovery for {hash} will retry: {error}");
            let _publication = self.storage.lock_publication().await;
            if !self.events.is_closed() {
                match self.database.run(move |database| database.thumbnail_book_format(hash)).await {
                    Ok(Some(_)) => self.events.publish(LibraryUpdate::ThumbnailFailed { book_id: hash, failure: error.failure() }),
                    Ok(None) => {}
                    Err(error) => log::warn!("could not publish thumbnail failure: {error}"),
                }
            }
            return Err(error);
        }
        Ok(())
    }
}

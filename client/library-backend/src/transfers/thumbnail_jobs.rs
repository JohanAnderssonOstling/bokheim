//! Generate and publish local thumbnails within the caller's processing flow.

use crate::library::LibraryResources;
use crate::LibraryError;
use book_model::BookFormat;
use content_address::BookId;
use cpu_contract::{as_cpu_reader, cover};
use library_model::{LibraryUpdate};
use operation_failure::Classified;
use std::io::SeekFrom;

impl LibraryResources {
    /// Generate and acknowledge artwork, leaving missing sources for discovery
    /// and failed work pending for the next batch.
    pub async fn run_thumbnail_job(&self, hash: BookId) -> Result<(), LibraryError> {
        let result = async {
            let mut empty_source = false;
            let has_cover = if self.storage.thumbnail_exists(&hash).await? {
                true
            } else {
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
                let mut thumbnail = None;
                let (mut reader, sidecar) = {
                    let Some(reader) = self.storage.open_book_reader(paths.clone()).await? else { return Ok(()) };
                    let sidecar = if format == BookFormat::M4b { self.storage.m4b_sidecar_cover(paths).await? } else { None };
                    (reader, sidecar)
                };
                if let Some(bytes) = sidecar {
                    thumbnail = cover(&*self.cpu, bytes).await.ok();
                }
                if thumbnail.is_none() {
                    empty_source = reader.seek(SeekFrom::End(0))? == 0;
                    if !empty_source {
                        reader.seek(SeekFrom::Start(0))?;
                        thumbnail = self.cpu.generate_thumbnail(format.canonical_extension().to_owned(), as_cpu_reader(reader)).await?;
                    }
                }
                let has_cover = thumbnail.is_some();
                if let Some(thumbnail) = thumbnail {
                    self.storage.write_thumbnail(&hash, thumbnail, false).await?;
                }
                has_cover
            };
            self.database
                .run(move |database| {
                    if empty_source {
                        database.discard_thumbnail_work(&hash)?;
                    } else {
                        database.complete_thumbnail_work(&hash, has_cover)?;
                    }
                    Ok(())
                })
                .await?;
            Ok::<_, LibraryError>(())
        }
        .await;
        if let Err(error) = &result {
            log::warn!("thumbnail recovery for {hash} will retry: {error}");
            self.events.publish(LibraryUpdate::ThumbnailFailed { book_id: hash, failure: error.failure() });
        }
        result
    }
}

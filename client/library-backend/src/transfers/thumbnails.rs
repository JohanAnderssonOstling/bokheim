//! Thumbnail transfer execution and notifications.
use crate::library::LibraryResources;
use crate::transfers::deadline::transfer_deadline;
use crate::transfers::error::asset_error;
use crate::transfers::policy::SMALL_REQUEST_TIMEOUT;
use crate::LibraryError;
use account_client::Session;
use content_address::BookId;
use std::collections::HashSet;
const MAX_THUMBNAIL_BYTES: usize = sync_common::MAX_THUMBNAIL_BYTES as usize;
use sync_common::api::assets::ThumbnailBatchEntry;

impl LibraryResources {
    async fn upload_cover(&self, hash: BookId) -> Result<Option<ThumbnailBatchEntry>, LibraryError> {
        let assets = self.storage.clone();
        let Some(bytes) = assets.read_thumbnail(&hash).await? else {
            self.database.run(move |database| database.request_missing_thumbnail(&hash)).await?;
            return Ok(None);
        };
        if bytes.len() > MAX_THUMBNAIL_BYTES || !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            assets.remove_thumbnail(hash).await?;
            self.database.run(move |database| database.request_missing_thumbnail(&hash)).await?;
            return Ok(None);
        }
        Ok(Some(ThumbnailBatchEntry { book_id: hash, bytes }))
    }

    /// Upload a bounded page in one request, enforcing its aggregate byte bound.
    /// Returns false when this batch must be retried as individual covers.
    pub(crate) async fn upload_thumbnail_batch(&self, hashes: &[BookId], session: Session) -> Result<bool, LibraryError> {
        let mut thumbnails = Vec::with_capacity(hashes.len());
        let mut total_bytes = 0usize;
        for hash in hashes {
            let Some(thumbnail) = self.upload_cover(*hash).await? else { continue };
            total_bytes = total_bytes.checked_add(thumbnail.bytes.len()).ok_or_else(|| LibraryError::from("thumbnail batch exceeds byte limit"))?;
            if total_bytes > sync_common::api::assets::MAX_THUMBNAIL_BATCH_BYTES {
                return if hashes.len() > 1 { Ok(false) } else { Err(LibraryError::from("thumbnail batch exceeds byte limit")) };
            }
            thumbnails.push(thumbnail);
        }
        if thumbnails.is_empty() {
            return Ok(true);
        }
        let uploaded = thumbnails.iter().map(|thumbnail| thumbnail.book_id).collect::<Vec<_>>();
        let response = transfer_deadline(SMALL_REQUEST_TIMEOUT, crate::transfers::upload_thumbnail_batch(&self.http_client, session.server_url(), session.token(), &self.remote_id, thumbnails)).await?;
        self.check_transfer_account(&session).await?;
        match response {
            Err(sync_transport::AssetResponseError::Rejected(_)) if hashes.len() > 1 => return Ok(false),
            result => result.map_err(asset_error)?,
        };
        self.database.run(move |database| database.record_server_covers(&uploaded)).await?;
        Ok(true)
    }
    /// Covers that are ready, received or missing are written once for the
    /// batch, also when it fails partway: what was stored still counts.
    pub(crate) async fn download_thumbnail_batch(&self, hashes: &[BookId], session: Session) -> Result<(), LibraryError> {
        let mut ready = Vec::new();
        let mut received = Vec::new();
        let mut missing = Vec::new();
        let result = async {
            let mut remaining = HashSet::<BookId>::new();
            for hash in hashes {
                if self.storage.thumbnail_exists(hash).await? {
                    ready.push(*hash);
                } else {
                    remaining.insert(*hash);
                }
            }
            if remaining.is_empty() {
                return Ok(());
            }
            let response = transfer_deadline(SMALL_REQUEST_TIMEOUT, crate::transfers::download_thumbnail_batch(&self.http_client, session.server_url(), session.token(), &self.remote_id, remaining.iter().copied().collect())).await?;
            self.check_transfer_account(&session).await?;
            let response = response.map_err(asset_error)?;
            for thumbnail in response.thumbnails {
                let hash = thumbnail.book_id;
                if !remaining.remove(&hash) {
                    return Err(LibraryError::from("thumbnail batch returned an unexpected or duplicate hash"));
                }
                if thumbnail.bytes.len() > MAX_THUMBNAIL_BYTES || !thumbnail.bytes.starts_with(&[0xff, 0xd8, 0xff]) {
                    return Err(LibraryError::from("thumbnail batch returned invalid bytes"));
                }
                self.storage.write_thumbnail(&hash, thumbnail.bytes, true).await?;
                self.check_transfer_account(&session).await?;
                received.push(hash);
                ready.push(hash);
            }
            self.check_transfer_account(&session).await?;
            for hash in response.missing {
                if !remaining.remove(&hash) {
                    return Err(LibraryError::from("thumbnail batch returned an invalid missing hash"));
                }
                missing.push(hash);
            }
            if !remaining.is_empty() {
                return Err(LibraryError::from("thumbnail batch omitted requested hashes"));
            }
            Ok(())
        }
        .await;
        self.database.run(move |database| database.complete_cover_downloads(&ready, &received, &missing)).await?;
        result
    }
}

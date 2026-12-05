//! Thumbnail transfer execution with host-supplied resizing and notifications.
use crate::LibraryError;
use crate::library::LibraryResources;
use crate::transfers::deadline::transfer_deadline;
use crate::transfers::error::asset_error;
use crate::transfers::policy::SMALL_REQUEST_TIMEOUT;
use account_client::Session;
use content_address::BookId;
use cpu_contract::resize;
use library_files::AssetStore;
use library_model::BlobKind;
use std::collections::HashSet;
const MAX_THUMBNAIL_BYTES: usize = sync_common::MAX_THUMBNAIL_BYTES as usize;
use sync_common::api::assets::ThumbnailBatchEntry;
use thumbnail_contract::BROWSE_THUMBNAIL_WIDTH;

impl LibraryResources {
    async fn upload_pair(&self, hash: BookId) -> Result<Option<ThumbnailBatchEntry>, LibraryError> {
        let assets = self.storage.clone();
        // Writers hold book leases while replacing local variants. An exclusive
        // lease keeps this upload snapshot from mixing two cover generations.
        let _lease = assets.try_exclusive_lease(&hash)?.ok_or_else(|| LibraryError::from("thumbnail is being updated"))?;
        let Some(bytes) = assets.read_bytes(BlobKind::Thumbnail, &hash).await? else { return Ok(None) };
        if bytes.len() > MAX_THUMBNAIL_BYTES || !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            self.discard_invalid_thumbnail(&assets, hash).await?;
            return Ok(None);
        }
        let browse_bytes = match assets.read_named(library_files::asset_store::thumbnail_variant_name(&hash, BROWSE_THUMBNAIL_WIDTH)).await? {
            Some(bytes) => bytes,
            None => resize(&*self.cpu, bytes.clone(), BROWSE_THUMBNAIL_WIDTH).await?,
        };
        if browse_bytes.len() > MAX_THUMBNAIL_BYTES || !browse_bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            self.discard_invalid_thumbnail(&assets, hash).await?;
            return Ok(None);
        }
        Ok(Some(ThumbnailBatchEntry { book_id: hash, bytes, browse_bytes }))
    }

    /// Upload a bounded page in one request, enforcing its aggregate byte bound.
    /// Returns false when this batch must be retried as individual covers.
    pub(crate) async fn upload_thumbnail_batch(&self, hashes: &[BookId], session: Session) -> Result<bool, LibraryError> {
        let mut thumbnails = Vec::with_capacity(hashes.len());
        let mut total_bytes = 0usize;
        for hash in hashes {
            let Some(pair) = self.upload_pair(*hash).await? else { continue };
            total_bytes = total_bytes.checked_add(pair.bytes.len() + pair.browse_bytes.len()).ok_or_else(|| LibraryError::from("thumbnail batch exceeds byte limit"))?;
            if total_bytes > sync_common::api::assets::MAX_THUMBNAIL_BATCH_BYTES {
                return if hashes.len() > 1 { Ok(false) } else { Err(LibraryError::from("thumbnail batch exceeds byte limit")) };
            }
            thumbnails.push(pair);
        }
        if thumbnails.is_empty() {
            return Ok(true);
        }
        let uploaded = thumbnails.iter().map(|thumbnail| thumbnail.book_id).collect::<Vec<_>>();
        let response = transfer_deadline(SMALL_REQUEST_TIMEOUT, crate::transfers::upload_thumbnail_batch(&self.http_client, session.server_url(), session.token(), &self.id, thumbnails)).await?;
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
        let assets = self.storage.clone();
        let mut ready = Vec::new();
        let mut received = Vec::new();
        let mut missing = Vec::new();
        let result: Result<(), LibraryError> = async {
            let mut remaining = HashSet::<BookId>::new();
            for thumbnail_hash in hashes {
                let is_local = assets.thumbnail_set_exists(thumbnail_hash).await?;
                if is_local {
                    ready.push(*thumbnail_hash);
                    continue;
                }
                // Fetch missing variants from the server instead of rebuilding
                // them from a previously downloaded master on this device.
                remaining.insert(*thumbnail_hash);
            }
            if remaining.is_empty() {
                return Ok(());
            }
            let response = transfer_deadline(SMALL_REQUEST_TIMEOUT, crate::transfers::download_thumbnail_batch(&self.http_client, session.server_url(), session.token(), &self.id, remaining.iter().copied().collect())).await?;
            self.check_transfer_account(&session).await?;
            let response = response.map_err(asset_error)?;
            for thumbnail in response.thumbnails {
                if !remaining.remove(&thumbnail.book_id) {
                    return Err(LibraryError::from("thumbnail batch returned an unexpected or duplicate hash"));
                }
                if thumbnail.bytes.len() > MAX_THUMBNAIL_BYTES || !thumbnail.bytes.starts_with(&[0xff, 0xd8, 0xff]) {
                    return Err(LibraryError::from("thumbnail batch returned invalid bytes"));
                }
                if thumbnail.browse_bytes.len() > MAX_THUMBNAIL_BYTES || !thumbnail.browse_bytes.starts_with(&[0xff, 0xd8, 0xff]) {
                    return Err(LibraryError::from("thumbnail batch returned invalid browse bytes"));
                }
                // Server artwork is already finished. The transfer supplies a
                // browse JPEG and a master; use the master for dense cards too,
                // preserving both images without cropping or re-encoding.
                assets.write_thumbnail_set(&thumbnail.book_id, &thumbnail.bytes, &thumbnail.browse_bytes, &thumbnail.bytes).await?;
                self.check_transfer_account(&session).await?;
                received.push(thumbnail.book_id);
                ready.push(thumbnail.book_id);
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
        let ready = self.database.run(move |database| database.complete_cover_downloads(&ready, &received, &missing).map(|()| ready)).await?;
        for hash in ready {
            self.events.cover_changed(hash);
        }
        result
    }
    /// The caller retains its exclusive book lease through deletion and retry scheduling.
    async fn discard_invalid_thumbnail(&self, assets: &AssetStore, book_id: BookId) -> Result<(), LibraryError> {
        assets.remove(BlobKind::Thumbnail, &book_id).await?;
        self.database.run(move |database| database.request_missing_thumbnail(&book_id)).await?;
        Ok(())
    }
}

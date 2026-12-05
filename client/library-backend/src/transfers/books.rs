//! Verified book upload/download workflows with host-supplied resources.
pub(crate) use super::deadline::transfer_deadline;
pub(crate) use crate::LibraryError;
use crate::library::LibraryResources;
use crate::transfers::error::asset_error;
pub(crate) use crate::transfers::policy::upload_timeout;
use account_client::Session;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::executor::run_blocking;
use content_address::BookId;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use futures_util::StreamExt;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use library_database::NativeBookSnapshot;
use library_database::{BookUploadSnapshot, DatabaseClient};
use library_files::AssetStore;
pub(crate) use library_model::BookUploadIntent;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use library_model::{BlobKind, DownloadProgress};
#[cfg(not(target_arch = "wasm32"))]
use library_services::events::DownloadAttempt;

#[cfg(target_arch = "wasm32")]
pub mod web_upload;

/// Local availability requires both committed presence and accessible bytes.
pub async fn local_book_available(database: &DatabaseClient, assets: &AssetStore, book: BookId) -> Result<bool, LibraryError> {
    let paths = database.run(move |database| database.book_paths(&book)).await?;
    Ok(assets.book_exists(&book, &paths).await? && database.run(move |database| database.is_book_downloaded(&book)).await?)
}

impl LibraryResources {
    #[cfg(not(target_arch = "wasm32"))]
    async fn refresh_local_upload(&self, snapshot: &BookUploadSnapshot, intent: &BookUploadIntent) -> Result<(), LibraryError> {
        if self
            .database
            .run({
                let book = intent.book_id;
                move |database| database.canonical_content_hash(book)
            })
            .await?
            .is_some()
        {
            return Ok(());
        }
        let assets = self.storage.clone();
        let _lease = assets.lease_book(&intent.book_id).await?;
        let Some(mut reader) = assets.open_book_reader(&intent.book_id, snapshot.paths.clone()).await? else { return Ok(()) };
        let (checksum, size) = run_blocking(move || -> std::io::Result<_> {
            use std::io::Seek;
            let checksum = content_address::hash_reader(&mut reader)?;
            Ok((checksum, reader.stream_position()?))
        })
        .await??;
        if Some(checksum) == intent.byte_checksum && size == intent.size_bytes {
            return Ok(());
        }
        let replacement = BookUploadIntent { byte_checksum: Some(checksum), size_bytes: size, ..intent.clone() };
        if self
            .database
            .run({
                let previous = intent.clone();
                move |database| database.refresh_book_upload(previous, replacement)
            })
            .await?
        {
            log::info!("refreshed obsolete first upload for {}", intent.book_id);
        }
        Ok(())
    }

    /// Upload a version already admitted by the page's manifest negotiation.
    pub(crate) async fn upload_blob_version(&self, snapshot: &BookUploadSnapshot, planned: &BookUploadIntent, session: Session) -> Result<(), LibraryError> {
        let assets = self.storage.clone();
        let book_id = &planned.book_id;
        let Some(intent) = snapshot.intent.as_ref() else {
            return Ok(());
        };
        if planned != intent {
            return Err(LibraryError::from("upload intent changed during transfer"));
        }
        let file_name = snapshot.paths.first().map(|path| path.file_name()).unwrap_or("unknown file");
        let Some(book) = assets.verified_book_reader_with_checksum(*book_id, snapshot.paths.clone(), intent.byte_checksum).await? else {
            #[cfg(not(target_arch = "wasm32"))]
            self.refresh_local_upload(snapshot, intent).await?;
            return Err(LibraryError::from(format!("local book is unavailable or invalid: {file_name}")));
        };
        if book.length == 0 {
            return Err(LibraryError::from(format!("local book is empty: {file_name}")));
        }
        if intent.size_bytes != book.length {
            drop(book);
            #[cfg(not(target_arch = "wasm32"))]
            self.refresh_local_upload(snapshot, intent).await?;
            return Err(LibraryError::from("local bytes do not match queued book version"));
        }
        let uploaded_size = book.length;
        let uploaded_checksum = book.byte_checksum;
        #[cfg(not(target_arch = "wasm32"))]
        {
            transfer_deadline(
                upload_timeout(intent.size_bytes),
                sync_transport::upload_book_stream_with_checksum(
                    &self.http_client,
                    session.server_url(),
                    session.token(),
                    &self.id,
                    book_id,
                    Some(uploaded_checksum),
                    intent.size_bytes,
                    reqwest::Body::wrap_stream(book.into_upload_stream()),
                ),
            )
            .await?
            .map_err(asset_error)?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let endpoint = sync_transport::blob_endpoint(session.server_url(), &self.id, book_id)?;
            transfer_deadline(upload_timeout(book.length), web_upload::upload(&book, &endpoint, session.token())).await??;
        }
        #[cfg(target_arch = "wasm32")]
        drop(book);
        let owned_book = *book_id;
        let owned_size_bytes = Some(uploaded_size);
        self.database.run(move |database| database.confirm_uploaded_content_with_pdf(owned_book, uploaded_checksum, owned_size_bytes, None)).await?;
        Ok(())
    }

    /// Native only: the browser streams books it does not hold instead of
    /// downloading them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn download_blob(&self, book: &NativeBookSnapshot, attempt: &DownloadAttempt, session: Session) -> Result<(), LibraryError> {
        let book_id = &book.book_id;
        let assets = self.storage.clone();
        attempt.progress(DownloadProgress::ZERO);
        let endpoint = sync_transport::blob_endpoint(session.server_url(), &self.id, book_id)?;
        let response = self.http_client.get(endpoint).bearer_auth(session.token()).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let owned_hash = *book_id;
            self.database.run(move |database| database.forget_remote_asset(BlobKind::Book, &owned_hash)).await?;
            return Ok(());
        }
        let response = crate::transfers::validate_streaming_asset_response(response).map_err(asset_error)?;
        let server_checksum = response
            .headers()
            .get("x-bokheim-content-hash")
            .map(|value| value.to_str().ok().and_then(|value| value.parse::<content_address::ContentHash>().ok()).ok_or_else(|| LibraryError::from("invalid server book checksum")))
            .transpose()?;
        let owned_book = *book_id;
        let known_checksum = self.database.run(move |database| database.canonical_content_hash(owned_book)).await?;
        if known_checksum.zip(server_checksum).is_some_and(|(known, server)| known != server) {
            return Err(LibraryError::from("server book revision differs from its canonical checksum"));
        }
        let checksum = known_checksum.or(server_checksum).ok_or_else(|| LibraryError::from("book checksum is unavailable"))?;
        let total_bytes = response.content_length();
        let mut destination = {
            assets.ensure_placement_parent(&book.relative_path)?;
            assets.begin_book_write(&book.relative_path, book_id)?
        };
        let mut completed_bytes = 0_u64;
        let mut reported_percent = 0_u8;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            completed_bytes = completed_bytes.saturating_add(chunk.len() as u64);
            destination.write_all(&chunk).await?;
            if let Some(total) = total_bytes.filter(|total| *total > 0) {
                let progress = DownloadProgress::from_ratio(completed_bytes, total);
                let percent = (progress.value() * 100.0) as u8;
                if percent > reported_percent {
                    reported_percent = percent;
                    attempt.progress(progress);
                }
            }
        }
        // A local flush/sync failure says nothing about the server's copy.
        let destination = destination.finish_book().await?;
        if destination.byte_checksum() != checksum {
            let owned_hash = *book_id;
            self.database.run(move |database| database.forget_remote_asset(BlobKind::Book, &owned_hash)).await?;
            return Err(LibraryError::from("download checksum does not match"));
        }
        let assets = assets.clone();
        let planned = book.clone();
        let root_access = assets.lock_root_shared().await;
        let lease = assets.lease_book(book_id).await?;
        let (prepared, root_access) = run_blocking(move || {
            // Directory moves and eviction must not relocate an Android
            // compatibility copy while it is still being written. Release
            // this lease before waiting for the library gate below.
            let _lease = lease;
            (destination.prepare_download(&assets, &planned.relative_path, &planned.occupied_names, planned.format == book_model::BookFormat::Mp3Folder, &planned.audiobook_track_titles), root_access)
        })
        .await?;
        let mut prepared = prepared?;
        let result = async {
            let _publication = self.storage.lock_publication().await;
            let storage = &self.storage;
            // Revalidate the planned placement before publishing downloaded bytes.
            let owned_hash = *book_id;
            let directory = book.directory;
            let current = self.database.run(move |database| database.book_download_snapshot(&owned_hash, Some(directory))).await?;
            let Some(current) = current.filter(|current| current.name == book.name && current.relative_path == book.relative_path && current.format == book.format && current.audiobook_track_titles == book.audiobook_track_titles) else {
                return Ok(());
            };
            if !attempt.is_current() {
                return Ok(());
            }
            let published = prepared.publish(storage, &current.occupied_names)?;
            let owned_thumbnail_set_exists = storage.thumbnail_set_exists(book_id).await?;
            self.database.run(move |database| database.complete_downloaded_book_with_content(current, published, completed_bytes, checksum, owned_thumbnail_set_exists)).await?;
            Ok(())
        }
        .await;
        // Stale/duplicate downloads may own an entire extracted tree. Cleanup
        // must also run off the library thread, after releasing the gate.
        run_blocking(move || {
            let _root = root_access;
            drop(prepared);
        })
        .await?;
        result
    }
}

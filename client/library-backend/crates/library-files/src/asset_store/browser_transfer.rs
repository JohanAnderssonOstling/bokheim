//! Stream verified storage copies into OPFS without buffering the whole book.
use super::{AssetStore, AssetStoreError, StagedBook, VerifiedBook, imp};
use content_address::ContentHash;
use client_platform_runtime::executor::storage_call;
use tokio::sync::oneshot;

impl AssetStore {
    /// Stage a verified local book using its existing byte checksum.
    pub async fn copy_verified_book(&self, source: &VerifiedBook) -> Result<StagedBook, AssetStoreError> {
        let checksum = source.byte_checksum;
        imp::stage_verified_book(&self.0, &source.reader, checksum).await
    }

    pub async fn stage_transfer_chunks<F>(&self, length: u64, expected: Option<ContentHash>, mut read: F) -> Result<StagedBook, AssetStoreError>
    where
        F: AsyncFnMut(u64, usize) -> Result<Vec<u8>, AssetStoreError> + Send + 'static,
    {
        if length == 0 {
            return Err(AssetStoreError::other("book is empty"));
        }
        let store = self.clone();
        let (owner, mut cancelled) = oneshot::channel::<()>();
        let result = storage_call(move || async move {
            let mut offset = 0;
            let copying = imp::stage_chunks(&store.0, expected, async || {
                let count = (length - offset).min(256 * 1024) as usize;
                if count == 0 {
                    return Ok(Vec::new());
                }
                let bytes = read(offset, count).await?;
                if bytes.len() != count {
                    return Err(AssetStoreError::other("transferred book ended unexpectedly"));
                }
                offset += count as u64;
                Ok(bytes)
            });
            tokio::select! {
                biased;
                _ = &mut cancelled => Err(AssetStoreError::other("book transfer was cancelled")),
                result = copying => result,
            }
        })
        .await
        .map_err(AssetStoreError::other)?;
        drop(owner);
        result
    }
}

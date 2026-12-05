//! Import storage lifecycle. The caller retains the content lease and metadata commit.
use super::{AssetStore, AssetStoreError, PublishedStagedBook, StagedBook};
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::executor::run_blocking;
#[cfg(target_arch = "wasm32")]
use client_platform_runtime::executor::storage_call;
use library_model::RelativeBookPath;

impl AssetStore {
    #[cfg(target_arch = "wasm32")]
    pub async fn stage_book(&self, _relative: RelativeBookPath, mut source: Box<dyn std::io::Read + Send>) -> Result<StagedBook, AssetStoreError> {
        let store = self.clone();
        storage_call(move || async move { super::imp::stage_book(&store.0, source.as_mut()).await }).await.map_err(AssetStoreError::other)?
    }

    /// Prepare, publish and flush one import using a resolved placement. The
    /// caller validates its destination first and commits metadata afterward.
    pub async fn publish_import(&self, staged: StagedBook, relative: RelativeBookPath, occupied: Vec<String>, audiobook_archive: bool) -> Result<PublishedStagedBook, AssetStoreError> {
        // Dispatched work may outlive the caller, so retain its own file lease.
        let lease = self.lease_book(&staged.book_id()).await?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let store = self.clone();
            let root = self.lock_root_shared().await;
            run_blocking(move || {
                let _access = (root, lease);
                if !store.root_available() {
                    return Err(AssetStoreError::other("library folder is unavailable"));
                }
                let mut prepared = staged.prepare_download(&store, &relative, &occupied, audiobook_archive, &[])?;
                prepared.publish(&store, &occupied)
            })
            .await
            .map_err(AssetStoreError::other)?
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (occupied, audiobook_archive);
            storage_call(move || async move {
                let _lease = lease;
                staged.commit().await?;
                Ok(PublishedStagedBook { physical_size_bytes: None, name: relative.file_name().to_owned(), relative_path: String::new(), published: true, fingerprint: None })
            })
            .await
            .map_err(AssetStoreError::other)?
        }
    }
}

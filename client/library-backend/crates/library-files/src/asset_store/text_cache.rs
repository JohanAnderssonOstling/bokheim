//! Expendable prepared text, published only after a complete staged write.

use super::{AssetStore, AssetStoreError};
use book_access::BookReader;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::executor::run_blocking;
#[cfg(target_arch = "wasm32")]
use client_platform_runtime::executor::storage_call;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem as fs;
#[cfg(not(target_arch = "wasm32"))]
use client_platform_runtime::filesystem::temporary;
use content_address::ContentHash;
use std::io::{self, Seek, Write};

pub trait TextCacheWriter: Write + Seek {}
impl<W: Write + Seek> TextCacheWriter for W {}

impl AssetStore {
    /// Decode through one open file on the storage executor, without collecting
    /// the serialized cache in memory. An absent file does not call the decoder.
    pub async fn read_text_cache<T, F>(&self, checksum: ContentHash, read: F) -> Result<Option<T>, AssetStoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut dyn BookReader) -> io::Result<T> + Send + 'static,
    {
        let name = format!("text-cache-v1/{checksum}");
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::io::ErrorKind;
            let store = self.clone();
            run_blocking(move || {
                if store.is_retired() {
                    return Ok(None);
                }
                let mut reader = match fs::open(store.0.assets_root.join(name)) {
                    Ok(reader) => reader,
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(error),
                };
                read(&mut reader).map(Some)
            })
            .await
            .map_err(AssetStoreError::other)?
        }
        #[cfg(target_arch = "wasm32")]
        {
            let name = super::imp::name(&self.0, name);
            storage_call(move || async move {
                let Some(mut reader) = client_platform_web::web_storage::open_reader(&name).await.map_err(AssetStoreError::other)? else { return Ok(None) };
                read(&mut reader).map(Some).map_err(AssetStoreError::from)
            })
            .await
            .map_err(AssetStoreError::other)?
        }
    }

    pub async fn write_text_cache<F>(&self, checksum: ContentHash, write: F) -> Result<(), AssetStoreError>
    where
        F: FnOnce(&mut dyn TextCacheWriter) -> io::Result<bool> + Send + 'static,
    {
        let name = format!("text-cache-v1/{checksum}");
        #[cfg(not(target_arch = "wasm32"))]
        {
            use client_platform_runtime::filesystem as fs;
            use std::io::ErrorKind;
            let store = self.clone();
            run_blocking(move || {
                if store.is_retired() {
                    return Err(AssetStoreError::other("library folder is unavailable"));
                }
                let destination = store.0.assets_root.join(name);
                let directory = destination.parent().expect("text cache directory");
                match fs::create_dir(directory) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                let prefix = format!(".bokheim-text-{checksum}.part-");
                let mut staged = temporary::Builder::new().prefix(&prefix).tempfile_in(directory)?;
                if !write(staged.as_file_mut())? {
                    return Ok(());
                }
                if store.is_retired() {
                    return Err(AssetStoreError::other("library folder changed while caching text"));
                }
                staged.persist(&destination).map_err(|error| error.error)?;
                Ok(())
            })
            .await
            .map_err(AssetStoreError::other)?
        }
        #[cfg(target_arch = "wasm32")]
        {
            // OPFS stages a fresh physical file, flushes it, then atomically
            // publishes its name in the durable asset index.
            let name = super::imp::name(&self.0, name);
            client_platform_web::web_storage::write_file_with(&name, move |writer| write(writer)).await.map_err(AssetStoreError::other)
        }
    }
}

//! Browser OPFS stores book bytes; folder and trash changes are metadata-only.

pub(crate) use super::AssetStoreError;
use super::StagedBook;
use crate::hashing::{HashService, HashSession};
pub(crate) use book_access::BoxedBookReader;
use client_platform_web::web_storage::{self, FileWriter};
pub(crate) use content_address::BookId;
use content_address::ContentHash;
use library_model::RelativeBookPath;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Clone, Debug)]
pub(crate) struct Handle {
    pub(crate) namespace: String,
    pub(crate) hash_service: Arc<dyn HashService>,
}

pub(crate) async fn open_verified_reader(handle: &Handle, hash: &BookId) -> Result<Option<client_platform_web::web_storage::FileReader>, AssetStoreError> {
    client_platform_web::web_storage::open_reader(&name(handle, format!("book/{hash}"))).await.map_err(AssetStoreError::other)
}

static LEASES: LazyLock<Mutex<HashMap<String, (usize, bool)>>> = LazyLock::new(Default::default);

pub struct BookLease(pub(crate) String);
impl Drop for BookLease {
    fn drop(&mut self) {
        {
            let mut leases = LEASES.lock().expect("browser book leases");
            if let Some(count) = leases.get_mut(&self.0) {
                count.0 -= 1;
                if count.0 == 0 {
                    leases.remove(&self.0);
                }
            }
        }
    }
}

pub(crate) fn lease(handle: &Handle, hash: &str, exclusive: bool) -> Result<Option<BookLease>, AssetStoreError> {
    let key = name(handle, format!("book/{hash}"));
    {
        let mut leases = LEASES.lock().expect("browser book leases");
        if leases.get(&key).is_some_and(|(_, held_exclusive)| exclusive || *held_exclusive) {
            return Ok(None);
        }
        let entry = leases.entry(key.clone()).or_insert((0, exclusive));
        entry.0 += 1;
        Ok(Some(BookLease(key)))
    }
}

pub(crate) fn open(library_locator: &str, hash_service: Arc<dyn HashService>) -> Result<Handle, AssetStoreError> {
    Ok(Handle { namespace: namespace(library_locator)?, hash_service })
}

pub(crate) fn namespace(locator: &str) -> Result<String, AssetStoreError> {
    let id = locator.rsplit('/').next().ok_or_else(|| AssetStoreError::other("library locator has no id"))?;
    let id = id.parse::<library_model::LibraryId>().map_err(AssetStoreError::other)?;
    Ok(format!("assets/{id}"))
}

pub(crate) fn name(handle: &Handle, asset_name: String) -> String {
    format!("{}/{}", handle.namespace, asset_name)
}

/// One owner for staged import bytes and their incremental checksum. Sources
/// supply chunks; only finishing a nonempty, verified write yields a staged book.
pub(crate) struct StagingWriter {
    writer: FileWriter,
    hasher: Box<dyn HashSession>,
}

impl StagingWriter {
    pub(crate) async fn new(handle: &Handle) -> Result<Self, AssetStoreError> {
        let writer = web_storage::begin_write(&name(handle, "book/staged".into())).await.map_err(AssetStoreError::other)?;
        let hasher = handle.hash_service.start().await?;
        Ok(Self { writer, hasher })
    }

    pub(crate) async fn write_all(&mut self, bytes: &[u8]) -> Result<(), AssetStoreError> {
        self.writer.write_all(bytes).await.map_err(AssetStoreError::other)?;
        self.hasher.update(bytes).await
    }

    pub(crate) async fn finish(self, handle: &Handle, expected: Option<ContentHash>) -> Result<StagedBook, AssetStoreError> {
        if self.writer.length() == 0 {
            return Err(AssetStoreError::other("book is empty"));
        }
        let checksum = self.hasher.finish().await?;
        if expected.is_some_and(|expected| checksum != expected) {
            return Err(AssetStoreError::other("transferred book failed content verification"));
        }
        Ok(staged_book(handle, self.writer, checksum))
    }
}

pub(crate) async fn stage_book(handle: &Handle, source: &mut (dyn std::io::Read + Send)) -> Result<StagedBook, AssetStoreError> {
    let mut writer = StagingWriter::new(handle).await?;
    // Keep chunk storage out of nested async frames on the WASM stack.
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read]).await?;
    }
    writer.finish(handle, None).await
}

/// Copies a picked browser file into book storage, hashing it on the way.
pub(crate) async fn stage_browser_file(handle: &Handle, file: &web_sys::File) -> Result<StagedBook, AssetStoreError> {
    let (writer, checksum) = web_storage::stage_selected_file(&name(handle, "book/staged".into()), file).await.map_err(AssetStoreError::other)?;
    Ok(staged_book(handle, writer, checksum))
}

pub(crate) async fn stage_verified_book(handle: &Handle, source: &web_storage::FileReader, checksum: ContentHash) -> Result<StagedBook, AssetStoreError> {
    let (writer, checksum) = source.copy_verified_to(&name(handle, "book/staged".into()), checksum).await.map_err(AssetStoreError::other)?;
    Ok(staged_book(handle, writer, checksum))
}

fn staged_book(handle: &Handle, writer: FileWriter, checksum: ContentHash) -> StagedBook {
    let book_id = BookId::from_initial_content(checksum);
    let size_bytes = writer.length();
    let destination = name(handle, format!("book/{book_id}"));
    StagedBook { byte_checksum: checksum, writer, book_id, size_bytes, destination }
}

pub(crate) async fn evict_book_files(handle: &Handle, book: BookId, _paths: Vec<RelativeBookPath>, lease: BookLease) -> Result<BookLease, AssetStoreError> {
    let name = name(handle, format!("book/{book}"));
    client_platform_runtime::executor::run_blocking(move || {
        web_storage::remove_file(&name).map_err(AssetStoreError::other)?;
        Ok(lease)
    })
    .await
    .map_err(AssetStoreError::other)?
}

pub(crate) async fn read_bytes(handle: &Handle, asset_name: String) -> Result<Option<Vec<u8>>, AssetStoreError> {
    client_platform_web::web_storage::read_file(&name(handle, asset_name)).await.map_err(AssetStoreError::other)
}

pub(crate) async fn open_reader(handle: &Handle, asset_name: String) -> Result<Option<BoxedBookReader>, AssetStoreError> {
    let name = name(handle, asset_name);
    client_platform_web::web_storage::open_reader(&name).await.map(|reader| reader.map(|reader| Box::new(reader) as BoxedBookReader)).map_err(AssetStoreError::other)
}

pub(crate) async fn write(handle: &Handle, asset_name: String, bytes: &[u8]) -> Result<(), AssetStoreError> {
    client_platform_web::web_storage::write_file(&name(handle, asset_name), bytes).await.map_err(AssetStoreError::other)
}

pub(crate) fn remove(handle: &Handle, asset_name: String) -> Result<bool, AssetStoreError> {
    client_platform_web::web_storage::remove_file(&name(handle, asset_name)).map_err(AssetStoreError::other)
}

pub(crate) fn exists(handle: &Handle, asset_name: String) -> Result<bool, AssetStoreError> {
    client_platform_web::web_storage::file_exists(&name(handle, asset_name)).map_err(AssetStoreError::other)
}

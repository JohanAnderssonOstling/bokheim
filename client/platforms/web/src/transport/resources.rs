//! Browser resources released with their Rust owner.
use crate::web_storage::{FileReader, StorageError};
use std::ops::Range;
use wasm_bindgen::prelude::*;
pub struct BlobUrl(String);
impl BlobUrl {
    pub fn new(blob: &web_sys::Blob) -> Result<Self, JsValue> {
        web_sys::Url::create_object_url_with_blob(blob).map(Self)
    }
    pub fn url(&self) -> &str {
        &self.0
    }
}
impl Drop for BlobUrl {
    fn drop(&mut self) {
        let _ = web_sys::Url::revoke_object_url(&self.0);
    }
}

use wasm_callback::future_to_promise_aborting;
/// Keeps a local media URL and the storage generation it references alive
/// until playback is released.
pub struct LocalMediaLease {
    _urls: Vec<BlobUrl>,
    _file: FileReader,
}

pub async fn local_media_lease(file: FileReader) -> Result<(String, LocalMediaLease), StorageError> {
    let url = BlobUrl::new(&file.upload_file().await?)?;
    let value = url.url().to_owned();
    Ok((value, LocalMediaLease { _urls: vec![url], _file: file }))
}

/// Exposes validated ZIP entry ranges as local MP3 resources. Each range is
/// an exact slice of the pinned archive blob; callers validate track metadata.
pub async fn local_track_media_lease(file: FileReader, ranges: impl ExactSizeIterator<Item = Range<u64>>) -> Result<(Vec<String>, LocalMediaLease), StorageError> {
    let archive = file.upload_file().await?;
    let mut urls = Vec::with_capacity(ranges.len());
    for range in ranges {
        if range.start >= range.end || range.end > archive.size() as u64 {
            return Err("Downloaded audiobook has an invalid track index".into());
        }
        let audio = archive.slice_with_f64_and_f64_and_content_type(range.start as f64, range.end as f64, "audio/mpeg")?;
        urls.push(BlobUrl::new(&audio)?);
    }
    let values = urls.iter().map(|url| url.url().to_owned()).collect();
    Ok((values, LocalMediaLease { _urls: urls, _file: file }))
}

pub struct AsyncCallback(Closure<dyn FnMut() -> js_sys::Promise>);
impl AsyncCallback {
    pub fn new<F, Fut>(mut callback: F) -> Self
    where
        F: FnMut() -> Fut + 'static,
        Fut: std::future::Future<Output = Result<JsValue, JsValue>> + 'static,
    {
        Self(Closure::own_aborting(move || future_to_promise_aborting(callback())))
    }
    pub fn value(&self) -> JsValue {
        self.0.as_ref().clone()
    }
}

//! Browser CPU transport and source lifetimes over the CPU worker.

use super::transport::{cpu, range::Server};
use client_platform_runtime_core::executor::{BoxedBackendFuture, storage_call};
use cpu_contract::{Artifact, BookTask, BoxedCpuReader, CpuError, CpuHost, CpuRequest, CpuResponse};
use operation_failure::OperationError;
use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom};
use wasm_bindgen::JsValue;

thread_local! {
    static TAXONOMY: RefCell<Option<Artifact>> = const { RefCell::new(None) };
}

/// The snapshot the database worker's taxonomy came from. Inspection checks
/// subject codes against the taxonomy, and the CPU worker, a separate module,
/// loads this snapshot itself on its first inspection.
pub fn set_taxonomy(artifact: Artifact) {
    TAXONOMY.with(|slot| *slot.borrow_mut() = Some(artifact));
}

/// All CPU worker requests share encoding, taxonomy selection, and decoding.
async fn send(mut request: CpuRequest, source: JsValue) -> Result<CpuResponse, CpuError> {
    if let CpuRequest::Book { task: BookTask::Inspect { .. }, taxonomy } = &mut request {
        *taxonomy = TAXONOMY.with(|slot| slot.borrow().clone());
    }
    let bytes = rmp_serde::to_vec_named(&request)?;
    let response = cpu::request_with_source(bytes, source)?.await?;
    rmp_serde::from_slice::<Result<CpuResponse, OperationError>>(&response)?.map_err(CpuError::from)
}

#[derive(Default)]
pub struct WebHost;

/// CPU execution through the browser worker transport.
pub fn new() -> impl CpuHost {
    WebHost
}

impl CpuHost for WebHost {
    fn book(&self, task: BookTask, reader: BoxedCpuReader) -> BoxedBackendFuture<'_, Result<CpuResponse, CpuError>> {
        Box::pin(async move {
            storage_call(move || async move {
                let server = serve_reader(reader)?;
                send(CpuRequest::Book { task, taxonomy: None }, server.source()).await
            })
            .await?
        })
    }
    fn request(&self, request: CpuRequest) -> BoxedBackendFuture<'_, Result<CpuResponse, CpuError>> {
        Box::pin(async move { storage_call(move || send(request, JsValue::UNDEFINED)).await? })
    }
}

/// Dropping the range server releases the request's worker-side stream.
fn serve_reader<R: Read + Seek + Send + 'static>(mut reader: R) -> Result<Server, OperationError> {
    let length = reader.seek(SeekFrom::End(0))?;
    Server::new(length, move |offset, length| crate::reader::read_range(&mut reader, offset, length.min(256 * 1024)).map_err(OperationError::from))
}

//! Browser storage and deployment adapters for subject reference data.

use crate::StartupError;
use js_sys::{Uint8Array, global};
use operation_failure::{Failure, OperationError};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Response, WorkerGlobalScope};

mod bisac;
mod taxonomy;

pub use bisac::install as initialize_bisac_reference;
pub use taxonomy::install_bundled_matching as initialize_bundled_taxonomy;

pub(crate) async fn initialize() -> Result<(), StartupError> {
    initialize_bisac_reference().await?;
    taxonomy::install().await
}

/// Fetch a deployed application asset. Fetch decodes its HTTP content encoding.
async fn download_bundle(filename: &str) -> Result<Vec<u8>, StartupError> {
    let base = js_sys::Reflect::get(&global(), &"__BOKHEIM_ASSET_BASE__".into()).ok().and_then(|base| base.as_string()).unwrap_or_else(|| "./".into());
    download_url(&format!("{}/{filename}", base.trim_end_matches('/'))).await
}

async fn download_url(filename: &str) -> Result<Vec<u8>, StartupError> {
    let scope: WorkerGlobalScope = global().dyn_into().map_err(|_| "Reference data requires a worker")?;
    let response: Response = JsFuture::from(scope.fetch_with_str(filename)).await.map_err(OperationError::from)?.dyn_into().map_err(|_| format!("Invalid {filename} response"))?;
    if !response.ok() {
        let message = format!("{filename} download returned HTTP {}", response.status());
        return Err(match Failure::from_http_status(response.status()) {
            Some(failure) => OperationError::classified(failure, message),
            None => OperationError::new(message),
        }
        .into());
    }
    let buffer = JsFuture::from(response.array_buffer().map_err(OperationError::from)?).await.map_err(OperationError::from)?;
    Ok(Uint8Array::new(&buffer).to_vec())
}

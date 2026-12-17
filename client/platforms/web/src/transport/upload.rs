use client_platform_runtime_core::task_scope::OnDrop;
use operation_failure::{Failure, OperationError};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

pub async fn put_blob(file: &web_sys::Blob, url: &str, request_headers: &[(&str, &str)]) -> Result<u16, OperationError> {
    let abort = web_sys::AbortController::new()?;
    let _cancel = OnDrop::new(|| abort.abort());
    let headers = web_sys::Headers::new()?;
    for (name, value) in request_headers {
        headers.set(name, value)?;
    }
    let options = web_sys::RequestInit::new();
    options.set_method("PUT");
    options.set_headers(&headers);
    options.set_body(file);
    options.set_signal(Some(&abort.signal()));
    // fetch may be the coordinator bridge; it must preserve the Blob body.
    let scope: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let response: web_sys::Response = JsFuture::from(scope.fetch_with_str_and_init(url, &options)).await.map_err(|error| OperationError::classified(Failure::Offline, OperationError::from(error)))?.dyn_into()?;
    Ok(response.status())
}

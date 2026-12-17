//! Browser tab ownership, worker creation, and storage initialization.
use crate::{
    import_worker,
    transport::{cpu, import_io},
    web_storage::{self, StorageInitError},
};
use client_platform_runtime_core::executor;
use operation_failure::OperationError;
use std::future::Future;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/host/single_tab.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = tryAcquireTab)]
    async fn try_acquire_tab() -> Result<bool, JsValue>;
}

/// Start the storage owner using the application's Wasm entry point. The
/// application receives platform initialization results on that owner and
/// controls its lifetime through the supplied future.
pub async fn start_storage<F: Future<Output = ()> + 'static>(asset_base: &str, wasm_shim: &str, run: impl FnOnce(Result<(), StorageInitError>) -> F + Send + 'static) -> Result<(), StorageInitError> {
    if !try_acquire_tab().await.map_err(|error| StorageInitError::from(OperationError::from(error)))? {
        return Err(StorageInitError::Busy("Another tab owns browser storage".to_owned()));
    }
    let base = web_sys::window().ok_or(StorageInitError::Unavailable)?.location().href().map_err(|error| StorageInitError::from(OperationError::from(error)))?;
    let base = web_sys::Url::new_with_base(&format!("{}/", asset_base.trim_end_matches('/')), &base).map_err(|error| StorageInitError::from(OperationError::from(error)))?.href();
    wasm_thread::Builder::new().name("bokheim-storage".into()).wasm_bindgen_shim_url(format!("{base}{wasm_shim}")).spawn_async(move || async move { run(initialize_storage(&base).await).await }).map(|_| ()).map_err(|error| StorageInitError::Executor(std::sync::Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(error))))
}

async fn initialize_storage(base: &str) -> Result<(), StorageInitError> {
    js_sys::Reflect::set(&js_sys::global(), &"__BOKHEIM_ASSET_BASE__".into(), &JsValue::from_str(base)).map_err(|error| StorageInitError::from(OperationError::from(error)))?;
    cpu::initialize(format!("{base}cpu_worker_loader.js"));
    import_worker::initialize(&format!("{base}import_worker_loader.js")).map_err(|error| StorageInitError::Executor(std::sync::Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(error))))?;
    import_io::initialize().map_err(|error| StorageInitError::Executor(std::sync::Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(error))))?;
    executor::initialize_storage_executor().map_err(|error| StorageInitError::Executor(std::sync::Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(error))))?;
    web_storage::initialize().await.map_err(|error| StorageInitError::Executor(std::sync::Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(error))))
}

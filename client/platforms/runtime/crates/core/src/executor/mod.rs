//! Target-selected async executor. Backend operations use this one boundary;
//! native hosts get Tokio's thread pool and browser hosts get the local event
//! loop required by Fetch and single-connection SQLite.

use std::error::Error;
use std::io;
use std::future::Future;
use tokio::sync::oneshot;

pub type BackendExecutorError = Box<dyn Error + Send + Sync>;

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "operation timed out")
}

#[cfg(not(target_arch = "wasm32"))]
pub trait BackendSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> BackendSend for T {}

#[cfg(target_arch = "wasm32")]
pub trait BackendSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> BackendSend for T {}

pub trait BackendOutput: BackendSend + 'static {}
impl<T: BackendSend + 'static> BackendOutput for T {}

pub trait BackendFuture<T>: Future<Output = T> + BackendSend + 'static {}
impl<T, F: Future<Output = T> + BackendSend + 'static> BackendFuture<T> for F {}

#[cfg(not(target_arch = "wasm32"))]
pub use futures_util::future::BoxFuture as BoxedBackendFuture;
#[cfg(target_arch = "wasm32")]
pub use futures_util::future::LocalBoxFuture as BoxedBackendFuture;

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{available_parallelism, block_on, dispatch_storage, initialize, run_blocking, sleep, spawn, spawn_detached, storage_cleanup, timeout, with_io_context};

#[cfg(target_arch = "wasm32")]
mod wasm;
#[cfg(target_arch = "wasm32")]
pub use wasm::*;

/// Accepted work retains its owner even if the caller stops awaiting its result.
pub fn submit<T: BackendOutput>(owner: impl BackendOutput, future: impl BackendFuture<T>) -> impl BackendFuture<Result<T, BackendExecutorError>> {
    let (reply, result) = oneshot::channel();
    spawn_detached(async move {
        let result = future.await;
        let _ = reply.send(result);
        drop(owner);
    });
    async move { result.await.map_err(|_| "backend operation stopped before completing".into()) }
}

mod task;
pub use task::BackendTask;

mod service;
pub use service::{local_service_on_current_thread, ServiceHandle};

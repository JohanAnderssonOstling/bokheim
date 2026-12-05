//! Typed calls to an event-loop owner. Futures are created on their owner;
//! only Rust arguments and results cross the thread boundary.
use super::BackendExecutorError;
use futures_util::{FutureExt, StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tokio::sync::{mpsc, oneshot};

type Job<S> = Box<dyn FnOnce(S) -> Option<LocalBoxFuture<'static, ()>> + Send>;

pub struct ServiceHandle<S> {
    submit: mpsc::UnboundedSender<Job<S>>,
}

impl<S> Clone for ServiceHandle<S> {
    fn clone(&self) -> Self {
        Self { submit: self.submit.clone() }
    }
}

impl<S: Clone + 'static> ServiceHandle<S> {
    /// Execute a synchronous command in receive order, without a task or timer.
    pub fn dispatch(&self, operation: impl FnOnce(S) + Send + 'static) -> Result<(), BackendExecutorError> {
        self.submit
            .send(Box::new(move |service| {
                if catch_unwind(AssertUnwindSafe(|| operation(service))).is_err() {
                    log::error!("service command panicked");
                }
                None
            }))
            .map_err(|_| "service is closed".into())
    }

    // Keep type erasure at the queue boundary. The operation creates its
    // future on the owner thread, so the future itself need not be Send.
    pub async fn call<T: Send + 'static, F: Future<Output = T> + 'static>(&self, operation: impl FnOnce(S) -> F + Send + 'static) -> Result<T, BackendExecutorError> {
        let (reply, result) = oneshot::channel();
        self.submit
            .send(Box::new(move |service| {
                Some(Box::pin(async move {
                    let outcome = AssertUnwindSafe(async move { operation(service).await }).catch_unwind().await;
                    let _ = reply.send(outcome.map_err(|_| "service operation panicked".into()));
                }))
            }))
            .map_err(|_| "service is closed")?;
        result.await.map_err(|_| "service stopped before replying")?
    }
}

async fn serve<S: Clone + 'static>(service: S, mut incoming: mpsc::UnboundedReceiver<Job<S>>) {
    let mut tasks = FuturesUnordered::new();
    loop {
        tokio::select! {
            job = incoming.recv() => match job {
                Some(job) => if let Some(task) = job(service.clone()) { tasks.push(task); },
                None => break,
            },
            Some(()) = tasks.next(), if !tasks.is_empty() => {},
        }
    }
    while tasks.next().await.is_some() {}
}

/// Starts an owner on the current local executor. Its resources never leave
/// this thread; only the returned handle can cross threads.
pub fn local_service_on_current_thread<S: Clone + 'static>(service: S) -> ServiceHandle<S> {
    let (submit, incoming) = mpsc::unbounded_channel();
    #[cfg(not(target_arch = "wasm32"))]
    tokio::task::spawn_local(serve(service, incoming));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(serve(service, incoming));
    ServiceHandle { submit }
}

//! A queue for complete operations. Library policy stays with the caller.
use client_platform_runtime::executor::{self, BackendFuture, BoxedBackendFuture};
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{mpsc, oneshot};

type Job = Box<dyn FnOnce() -> BoxedBackendFuture<'static, ()> + Send>;

#[derive(Clone, Debug)]
pub struct MutationQueue {
    sender: Arc<Mutex<Option<mpsc::UnboundedSender<Job>>>>,
}

impl MutationQueue {
    pub fn new() -> Self {
        let (sender, mut receiver) = mpsc::unbounded_channel::<Job>();
        executor::spawn_detached(async move {
            while let Some(job) = receiver.recv().await {
                // A failed job must not prevent later accepted jobs from running.
                let _ = AssertUnwindSafe(async move { job().await }).catch_unwind().await;
            }
        });
        Self { sender: Arc::new(Mutex::new(Some(sender))) }
    }

    /// Accepted jobs run in submission order, even when their observer is dropped.
    pub fn submit<T: Send + 'static, F: BackendFuture<T>>(&self, operation: impl FnOnce() -> F + Send + 'static) -> oneshot::Receiver<T> {
        self.enqueue(operation, false)
    }

    /// Seal submission and run the last operation after all accepted jobs.
    pub fn finish<T: Send + 'static, F: BackendFuture<T>>(&self, operation: impl FnOnce() -> F + Send + 'static) -> oneshot::Receiver<T> {
        self.enqueue(operation, true)
    }

    fn enqueue<T: Send + 'static, F: BackendFuture<T>>(&self, operation: impl FnOnce() -> F + Send + 'static, finish: bool) -> oneshot::Receiver<T> {
        let (reply, result) = oneshot::channel();
        let job: Job = Box::new(move || {
            Box::pin(async move {
                let _ = reply.send(operation().await);
            })
        });
        {
            let mut sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(sender) = sender.as_ref() {
                let _ = sender.send(job);
            }
            if finish {
                sender.take();
            }
        }
        result
    }
}

//! RAII cleanup and cancellation scopes for async work.
use futures_util::future::{Either, select};
use std::future::Future;

/// Capture before constructing an async block so even an unpolled future cleans up.
pub struct OnDrop<F: FnOnce()>(Option<F>);
impl<F: FnOnce()> OnDrop<F> {
    pub fn new(cleanup: F) -> Self {
        Self(Some(cleanup))
    }

    pub fn disarm(mut self) {
        self.0.take();
    }
}
impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(cleanup) = self.0.take() {
            cleanup();
        }
    }
}

/// Cancellation wins ties and drops the operation before returning to its owner.
pub fn until_cancelled<F: Future>(operation: F, cancelled: impl Future) -> impl Future<Output = Option<F::Output>> {
    // Keep one operation allocation across cancellation state transitions.
    let operation = Box::pin(operation);
    async move {
        futures_util::pin_mut!(cancelled);
        match select(cancelled, operation).await {
            Either::Left(_) => None,
            Either::Right((result, _)) => Some(result),
        }
    }
}

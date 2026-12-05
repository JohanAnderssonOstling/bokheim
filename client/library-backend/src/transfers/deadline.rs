//! Deadlines release owned request resources on cancellation.
use crate::LibraryError;
use client_platform_runtime::executor::timeout;
use std::{future::Future, time::Duration};

pub async fn transfer_deadline<T>(duration: Duration, request: impl Future<Output = T>) -> Result<T, LibraryError> {
    timeout(duration, request).await.map_err(|_| LibraryError::from(operation_failure::OperationError::classified(operation_failure::Failure::TimedOut, format!("asset request timed out after {} seconds", duration.as_secs()))))
}

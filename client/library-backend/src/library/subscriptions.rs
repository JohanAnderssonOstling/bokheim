//! Subscription requests and live resources owned by one library.

use super::LibraryHandle;
use crate::LibraryError;
use async_channel::{Receiver, RecvError, TryRecvError};
use library_model::LibraryUpdate;

/// Receives updates until this concrete library closes.
#[derive(Clone)]
pub struct LibraryUpdates {
    events: Receiver<LibraryUpdate>,
    owner: LibraryHandle,
}

impl LibraryUpdates {
    pub(crate) fn new(events: Receiver<LibraryUpdate>, owner: LibraryHandle) -> Self {
        Self { events, owner }
    }

    pub async fn recv(&self) -> Result<LibraryUpdate, RecvError> {
        tokio::select! {
            biased;
            _ = self.owner.closed() => Err(RecvError),
            update = self.events.recv() => update,
        }
    }

    pub fn try_recv(&self) -> Result<LibraryUpdate, TryRecvError> {
        if self.owner.is_closed() {
            return Err(TryRecvError::Closed);
        }
        self.events.try_recv()
    }
}

impl LibraryHandle {
    pub fn updates(&self) -> Result<LibraryUpdates, LibraryError> {
        let resources = &self.owner.resources;
        let updates = resources.events.subscribe();
        if self.is_closed() {
            return Err(LibraryError::from("library is no longer running"));
        }
        Ok(LibraryUpdates::new(updates, self.clone()))
    }
}

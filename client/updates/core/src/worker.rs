//! Serial update work, independent of any window or UI event loop.
#[cfg(not(target_arch = "wasm32"))]
use crate::coordinator::UpdateAction;
use crate::coordinator::UpdateView;
use crate::UpdateError;
#[cfg(not(target_arch = "wasm32"))]
use async_channel::{Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use std::panic::{catch_unwind, AssertUnwindSafe};

pub enum UpdateEvent {
    View(UpdateView),
    /// Optional host-provided status text accompanying a lifecycle state.
    Status(UpdateView, String),
    Failed(UpdateError),
    Panicked,
}

pub type PublishUpdate<'a> = dyn Fn(UpdateEvent) -> Result<(), UpdateError> + 'a;

/// Hosts choose the executor. Waiting for commands holds no OS thread, while
/// each accepted operation finishes before the next command is taken.
/// Work publishes intermediate progress and returns its final event.
#[cfg(not(target_arch = "wasm32"))]
pub async fn run<H>(
    mut host: H, mut automatic_check: bool, requests: Receiver<UpdateAction>, events: Sender<UpdateEvent>, mut work: impl FnMut(&mut H, Option<UpdateAction>, &PublishUpdate<'_>) -> Result<UpdateEvent, UpdateError>,
    view: impl Fn(&H) -> UpdateView,
) {
    let publish = |event| events.try_send(event).map_err(|_| UpdateError::from("update observer closed"));
    loop {
        let action = if std::mem::take(&mut automatic_check) {
            None
        } else {
            match requests.recv().await {
                Ok(action) => Some(action),
                Err(_) => break,
            }
        };
        let result = match catch_unwind(AssertUnwindSafe(|| work(&mut host, action, &publish))) {
            Ok(result) => result,
            Err(_) => {
                log::error!("update worker panicked");
                let _ = publish(UpdateEvent::Panicked);
                break;
            }
        };
        match result {
            Ok(event) => {
                if publish(event).is_err() {
                    break;
                }
            }
            Err(error) => {
                log::warn!("update work failed: {error}");
                let current = view(&host);
                let explained = matches!(current, UpdateView::NeedsSpace { .. } | UpdateView::NeedsPermission | UpdateView::WaitingForConnection);
                if publish(UpdateEvent::View(current)).is_err() || (!explained && publish(UpdateEvent::Failed(error)).is_err()) {
                    break;
                }
            }
        }
    }
}

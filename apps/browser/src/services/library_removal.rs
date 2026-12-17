//! Optional application-owned preparation before removing a configured library.
use futures_util::future::LocalBoxFuture;
use gpui::{App, BorrowAppContext, Global};
use library_management::ManagementError;
use library_model::LibraryId;
use operation_failure::OperationError;
use std::{
    collections::HashMap,
    future::Future,
    rc::{Rc, Weak},
};

pub type LibraryRemovalPreparation = LocalBoxFuture<'static, Result<(), OperationError>>;

/// Prepares application state before the browser deletes a library.
pub struct LibraryRemovalHook(pub fn(LibraryId, &mut App) -> LibraryRemovalPreparation);
impl Global for LibraryRemovalHook {}

#[derive(Default)]
struct RemovingLibraries(HashMap<LibraryId, Weak<RemovalLease>>);

struct RemovalLease;

impl RemovingLibraries {
    fn contains(&self, library: LibraryId) -> bool {
        self.0.get(&library).is_some_and(|lease| lease.strong_count() > 0)
    }

    fn begin(&mut self, library: LibraryId) -> Option<LibraryRemovalGuard> {
        self.0.retain(|_, lease| lease.strong_count() > 0);
        if self.contains(library) {
            return None;
        }
        let lease = Rc::new(RemovalLease);
        self.0.insert(library, Rc::downgrade(&lease));
        Some(LibraryRemovalGuard { _lease: lease, preparation: None })
    }
}
impl Global for RemovingLibraries {}

/// Held through preparation AND backend deletion, including cancellation.
pub(crate) struct LibraryRemovalGuard {
    // The task owns activity. Dropping it expires the registry's weak reference,
    // including cancellation, without borrowing the app or mutating shared state.
    _lease: Rc<RemovalLease>,
    preparation: Option<LibraryRemovalPreparation>,
}

impl LibraryRemovalGuard {
    /// Keep the guard alive through the caller's UI reconciliation as well.
    pub(crate) async fn run<T>(&mut self, remove: impl Future<Output = Result<T, ManagementError>>) -> Result<T, ManagementError> {
        if let Some(preparation) = self.preparation.take() {
            preparation.await?;
        }
        remove.await
    }
}

pub fn library_is_being_removed(library: LibraryId, cx: &App) -> bool {
    cx.try_global::<RemovingLibraries>().is_some_and(|state| state.contains(library))
}

pub(crate) fn begin_library_removal(library: LibraryId, cx: &mut App) -> Option<LibraryRemovalGuard> {
    let mut guard = cx.update_default_global::<RemovingLibraries, _>(|removing, _| removing.begin(library))?;
    let hook = cx.try_global::<LibraryRemovalHook>().map(|hook| hook.0);
    guard.preparation = hook.map(|hook| hook(library, cx));
    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_blocks_duplicates_until_the_task_drops_it() {
        let mut registry = RemovingLibraries::default();
        let library = LibraryId::from_u128(1);
        let guard = registry.begin(library).unwrap();
        assert!(registry.contains(library));
        assert!(registry.begin(library).is_none());
        drop(guard);
        assert!(!registry.contains(library));
        assert!(registry.begin(library).is_some());
    }

    #[test]
    fn cancelling_a_pending_task_expires_only_its_lease() {
        use futures_util::FutureExt;
        let mut registry = RemovingLibraries::default();
        let first = LibraryId::from_u128(1);
        let second = LibraryId::from_u128(2);
        let guard = registry.begin(first).unwrap();
        let other = registry.begin(second).unwrap();
        let task = async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        };
        assert!(task.now_or_never().is_none());
        assert!(!registry.contains(first));
        assert!(registry.contains(second));
        let replacement = registry.begin(first).unwrap();
        assert_eq!(registry.0.len(), 2);
        drop((other, replacement));
        assert!(!registry.contains(first));
        assert!(!registry.contains(second));
    }
}

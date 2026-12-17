//! A library owns its native watcher; changes request a finite application scan.

use crate::library::requests::LibraryRequests;
use notify::{event::ModifyKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) struct FolderWatcher {
    _watcher: RecommendedWatcher,
    active: Arc<AtomicBool>,
}

impl FolderWatcher {
    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

pub(crate) fn watch(root: &Path, work: Arc<LibraryRequests>) -> notify::Result<FolderWatcher> {
    let root = std::fs::canonicalize(root).map_err(notify::Error::io)?;
    let observed_root = root.clone();
    let active = Arc::new(AtomicBool::new(true));
    let observed_active = active.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if event.as_ref().is_ok_and(|event| event.kind.is_access()) {
            return;
        }
        if let Err(error) = &event {
            log::warn!("library filesystem watcher error for {}: {error}", observed_root.display());
        }
        if event.is_err() || event.as_ref().is_ok_and(|event| matches!(event.kind, EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))) && event.paths.iter().any(|path| path == &observed_root)) {
            observed_active.store(false, Ordering::Release);
        }
        let affected = match &event {
            Err(_) => true,
            Ok(event) if event.need_rescan() || event.paths.is_empty() => true,
            Ok(event) => event.paths.iter().any(|path| path.strip_prefix(&observed_root).is_ok_and(|relative| !relative.components().any(|component| component.as_os_str().to_string_lossy().starts_with('.')))),
        };
        if affected {
            work.scan();
        }
    })?;
    // Dropping this watcher also releases any partial registration on failure.
    watcher.watch(&root, RecursiveMode::Recursive)?;
    Ok(FolderWatcher { _watcher: watcher, active })
}

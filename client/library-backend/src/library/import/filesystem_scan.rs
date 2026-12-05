//! Filesystem discovery and inspection for one native library.

use crate::library::LibraryResources;
use crate::{ImportFailure, LibraryError};
use library_model::LibraryUpdate;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use book_model::BookFormat;
use client_platform_runtime::profiling::ProfileSpan;
use client_platform_runtime::task_scope::OnDrop;
use filesystem_scanner::filesystem_scan::{PUBLISH_BATCH_SIZE, ScanBookIndex, discover, discover_paths, inspect_files, inspect_files_with_failures};
use library_database::transfer::ImportedBook;
use library_database::{ContributorNameMatcher, FilesystemScan, InspectedFilesystemScan, ScanApplyResult, ScanSnapshot};
use tokio::{sync::oneshot, task::JoinSet};

struct ScanProfileStage {
    name: &'static str,
    files: usize,
    started: Option<Instant>,
    _detail: ProfileSpan,
}

impl ScanProfileStage {
    fn new(name: &'static str, files: usize) -> Self {
        Self { name, files, started: log::log_enabled!(target: "library_add_profile", log::Level::Debug).then(Instant::now), _detail: ProfileSpan::new(name, "scan_phase") }
    }
}

impl Drop for ScanProfileStage {
    fn drop(&mut self) {
        if let Some(started) = self.started {
            log::debug!(target: "library_add_profile", "stage={} files={} elapsed_ms={:.3}", self.name, self.files, started.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

pub(crate) enum FolderScan {
    Complete,
    /// Concurrent edits made observations stale; retry promptly.
    ChangedDuringScan,
    /// Pending file work excluded paths; wait for progress or a slow retry.
    Deferred,
    /// Discovery or inspection failed; retry without reporting a completed scan.
    Incomplete,
}

impl LibraryResources {
    /// Completes one walk even when concurrent changes require a follow-up.
    /// Scanning activity is separate from committed contents notifications.
    pub(crate) async fn scan_folder(&self) -> Result<FolderScan, LibraryError> {
        let _profile = ScanProfileStage::new("scan", 0);
        let assets = self.storage.clone();
        if !assets.root_available() {
            return Err(LibraryError::from(operation_failure::OperationError::classified(operation_failure::Failure::LibraryFolderUnavailable, "library folder identity is unavailable")));
        }
        self.scanning.store(true, Ordering::Release);
        self.events.publish(LibraryUpdate::Scanning(true));
        let scanning = OnDrop::new(|| {
            self.scanning.store(false, Ordering::Release);
            self.events.publish(LibraryUpdate::Scanning(false));
        });
        let profile = ScanProfileStage::new("snapshot", 0);
        let owned_pdf_inspection_version = book_inspection::inspection_version(BookFormat::Pdf);
        let snapshot = self.database.run(move |database| database.scan_snapshot(owned_pdf_inspection_version)).await?;
        drop(profile);
        let excluded = !snapshot.excluded_paths.is_empty();
        let scan = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(self.scan_once(snapshot))).await.unwrap_or_else(|_| Err(LibraryError::from("library scan panicked")));
        // Finish already committed observations even when a later batch failed.
        let files = self.finish_file_changes(Vec::new(), Vec::new(), true).await;
        let (result, readable) = scan?;
        files?;
        let outcome = if !readable {
            FolderScan::Incomplete
        } else if result == ScanApplyResult::AppliedNeedsRescan {
            FolderScan::ChangedDuringScan
        } else if excluded {
            FolderScan::Deferred
        } else {
            FolderScan::Complete
        };
        drop(scanning);
        Ok(outcome)
    }

    async fn scan_once(&self, snapshot: ScanSnapshot) -> Result<(ScanApplyResult, bool), LibraryError> {
        let mut contents_revision = self.database.run(move |database| database.scan_content_revision()).await?;
        let assets = self.storage.clone();
        let root_access = assets.lock_root_shared().await;
        // Walking directories and fingerprinting files is blocking I/O.
        // Keep it off the library thread.
        let (mut snapshot, mut discovery) = crate::executor::run_blocking({
            let root = assets.native_library_root().to_owned();
            move || {
                let _profile = ScanProfileStage::new("discovery", 0);
                let _root = root_access;
                let discovery = discover(root, &snapshot);
                (snapshot, discovery)
            }
        })
        .await?;
        let mut readable = discovery.readable;
        let mut needs_rescan = false;
        let known = Arc::new(ScanBookIndex::new(&snapshot));
        // Associate unchanged legacy audiobooks with their new fingerprints
        // before admitting new copies. Keep the two groups in separate batches
        // so identity lookups can see those committed aliases.
        discovery.files.sort_by_key(|file| !known.unchanged(&snapshot, file));
        let unchanged = discovery.files.partition_point(|file| known.unchanged(&snapshot, file));
        // Start PDFs and audiobook hashing ahead of publication so they overlap
        // across batch boundaries instead of waiting for each other. The inventory is
        // immutable; publication continues to refresh its own placement guards.
        let inspection_snapshot = Arc::new(snapshot.clone());
        let mut inspection_tasks = JoinSet::new();
        let batches = [&discovery.files[..unchanged], &discovery.files[unchanged..]]
            .into_iter()
            .flat_map(|files| files.chunks(PUBLISH_BATCH_SIZE))
            .map(|files| {
                let (ahead, others): (Vec<_>, Vec<_>) = files.iter().cloned().partition(|file| matches!(BookFormat::from_file_name(&file.name), Some(BookFormat::Pdf | BookFormat::M4b)) || file.directory_entry);
                let pending = if ahead.is_empty() {
                    None
                } else {
                    let snapshot = inspection_snapshot.clone();
                    let known = known.clone();
                    let cpu = self.cpu.clone();
                    let root = assets.native_library_root().to_owned();
                    let readable = discovery.readable;
                    let (sender, receiver) = oneshot::channel();
                    inspection_tasks.spawn(async move {
                        let inspected = inspect_files(root, &ahead, readable, &snapshot, &known, &cpu).await;
                        let _ = sender.send(inspected);
                    });
                    Some(receiver)
                };
                (files, others, pending)
            })
            .collect::<Vec<_>>();
        for (files, others, pending) in batches {
            let profile = ScanProfileStage::new("inspection", files.len());
            let mut inspected = inspect_files(assets.native_library_root(), &others, discovery.readable, &snapshot, &known, &self.cpu).await;
            if let Some(pending) = pending {
                let ahead = pending.await?;
                inspected.readable &= ahead.readable;
                inspected.books.extend(ahead.books);
                inspected.books.sort_by_key(|book| files.iter().position(|file| file.directory == book.parent_id && file.name == book.published.name));
            }
            drop(profile);
            if !assets.root_available() {
                return Err(LibraryError::from("library folder changed during scanning"));
            }
            readable &= inspected.readable;
            if inspected.books.is_empty() {
                tokio::task::yield_now().await;
                continue;
            }
            let (books, result) = self.admit_filesystem_batch(&mut snapshot, &discovery, InspectedFilesystemScan { readable, books: inspected.books }, false).await?;
            needs_rescan |= result == ScanApplyResult::AppliedNeedsRescan;
            discovery.directories.clear();
            self.publish_scan_changes(&mut contents_revision).await?;
            self.request_book_preparation(books.into_iter().map(|book| book.book_id));
            // Deliver queries and partial contents between publication batches.
            tokio::task::yield_now().await;
        }
        if !assets.root_available() {
            return Err(LibraryError::from("library folder changed during scanning"));
        }
        let _profile = ScanProfileStage::new("finalize", 0);
        let result = self.database.run(move |database| database.apply_filesystem_scan_batch(&mut snapshot, &discovery, InspectedFilesystemScan { readable, books: vec![] }, true, Some(ContributorNameMatcher::Normalized))).await?;
        self.publish_scan_changes(&mut contents_revision).await?;
        Ok((if needs_rescan { ScanApplyResult::AppliedNeedsRescan } else { result }, readable))
    }

    /// Persist proofs and admit the same inspected observations for discovery
    /// and explicit imports. Only a complete scan may reconcile missing files.
    pub(crate) async fn admit_filesystem_batch(&self, snapshot: &mut ScanSnapshot, discovery: &FilesystemScan, inspected: InspectedFilesystemScan, importing: bool) -> Result<(Vec<ImportedBook>, ScanApplyResult), LibraryError> {
        // Replacing a path also affects its previous identity, even when that
        // identity is absent from the newly admitted books.
        let replaced: Vec<_> =
            if importing { snapshot.placements.iter().filter(|old| inspected.books.iter().any(|book| old.directory == book.parent_id && old.name == book.published.name)).map(|old| old.book_id).collect() } else { Vec::new() };
        let known = snapshot.books.clone();
        let profile = ScanProfileStage::new("identity_lookup", inspected.books.len());
        let prepared = self.database.run(move |database| database.prepare_filesystem_scan_batch(&known, inspected)).await?;
        let contents = prepared.local_contents();
        let mut books = contents.iter().map(|(book, _)| *book).collect::<Vec<_>>();
        books.sort_unstable();
        books.dedup();
        drop(profile);
        let mut leases = Vec::new();
        if importing {
            for book in &books {
                leases.push(self.storage.lease_book(book).await?);
            }
        }
        let profile = ScanProfileStage::new("checksum_persistence", books.len());
        self.storage.remember_local_contents(contents).await?;
        drop(profile);
        if !self.storage.root_available() {
            return Err(LibraryError::from("library folder changed during admission"));
        }
        let _profile = ScanProfileStage::new("commit", books.len());
        let mut next = snapshot.clone();
        let discovery = discovery.clone();
        let (next, result, admitted) = self
            .database
            .run(move |database| {
                let (result, admitted) = database.apply_filesystem_observations(&mut next, &discovery, prepared, false, importing, Some(ContributorNameMatcher::Normalized))?;
                Ok((next, result, admitted))
            })
            .await?;
        *snapshot = next;
        if importing {
            for book in &admitted {
                super::operation::imported_book(book.book_id, book.created);
            }
            self.events.contents_changed();
            self.request_sync(false, admitted.iter().map(|book| book.book_id).chain(replaced));
        }
        Ok((admitted, result))
    }

    /// Admit selected paths through discovery and inspection without running a
    /// full scan or interpreting unselected paths as removals.
    pub(crate) async fn import_filesystem_paths(&self, paths: Vec<PathBuf>) -> Result<Vec<ImportFailure>, LibraryError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let version = book_inspection::inspection_version(BookFormat::Pdf);
        let mut snapshot = self.database.run(move |database| database.import_snapshot(version)).await?;
        let root = client_platform_runtime::filesystem::canonicalize(self.storage.native_library_root())?;
        let relative = paths.iter().map(|path| path.strip_prefix(&root).map(PathBuf::from)).collect::<Result<Vec<_>, _>>()?;
        let mut failures = Vec::new();
        for path in &relative {
            if snapshot.excluded_paths.iter().any(|excluded| path.starts_with(excluded) || PathBuf::from(excluded).starts_with(path)) {
                failures.push(ImportFailure::file(&[path.to_string_lossy().into_owned()], "selected path has unfinished placement work; retry the import"));
            }
        }
        let mut discovery = {
            let snapshot = snapshot.clone();
            let _root = self.storage.lock_root_shared().await;
            crate::executor::run_blocking(move || {
                let _root = _root;
                discover_paths(root, &snapshot, &relative)
            })
            .await?
        };
        if !discovery.readable {
            for path in &paths {
                failures.push(ImportFailure::folder(&[path.to_string_lossy().into_owned()], "could not read every entry in the selected tree"));
            }
        }
        let directories = discovery.directories.clone();
        let known = ScanBookIndex::new(&snapshot);
        discovery.files.sort_by_key(|file| !known.unchanged(&snapshot, file));
        let unchanged = discovery.files.partition_point(|file| known.unchanged(&snapshot, file));
        for files in [&discovery.files[..unchanged], &discovery.files[unchanged..]].into_iter().flat_map(|files| files.chunks(PUBLISH_BATCH_SIZE)) {
            for file in files {
                self.report_importing(&file.name);
            }
            let (inspected, failed) = inspect_files_with_failures(self.storage.native_library_root(), files, discovery.readable, &snapshot, &known, &self.cpu).await;
            failures.extend(failed.into_iter().map(|(path, error)| ImportFailure::file(&[path], &LibraryError::from(error))));
            if let Err(error) = self.admit_filesystem_batch(&mut snapshot, &discovery, inspected, true).await {
                // Isolate a rejected book without discarding other selected files.
                if !self.storage.root_available() {
                    return Err(error);
                }
                for file in files {
                    let (inspected, failed) = inspect_files_with_failures(self.storage.native_library_root(), std::slice::from_ref(file), discovery.readable, &snapshot, &known, &self.cpu).await;
                    failures.extend(failed.into_iter().map(|(path, error)| ImportFailure::file(&[path], &LibraryError::from(error))));
                    if let Err(error) = self.admit_filesystem_batch(&mut snapshot, &discovery, inspected, true).await {
                        failures.push(ImportFailure::file(&[file.path.clone()], &error));
                    }
                }
            }
            discovery.directories.clear();
            tokio::task::yield_now().await;
        }
        // Empty directories still need admission when the selection has no books.
        if discovery.files.is_empty() {
            self.admit_filesystem_batch(&mut snapshot, &discovery, InspectedFilesystemScan { readable: discovery.readable, books: Vec::new() }, true).await?;
        }
        for directory in directories {
            let id = directory.id;
            let expected = directory.relative_path.clone();
            let present = self
                .database
                .run(move |database| Ok(database.native_directory_path(id)?.is_some() && database.native_directory_projected_path(&id)?.as_deref().is_some_and(|path| path.trim_matches('/') == expected.trim_matches('/'))))
                .await?;
            if !present {
                failures.push(ImportFailure::folder(&[directory.relative_path], "folder changed during import; retry the import"));
            }
        }
        let files = discovery.files;
        let observed = self
            .database
            .run(move |database| files.into_iter().map(|file| Ok((file.path, database.observed_book_at_revision(file.directory, &file.name, file.fingerprint)?))).collect::<Result<Vec<_>, library_database::DatabaseError>>())
            .await?;
        for (path, book) in observed {
            match book {
                Some(_) => {}
                None if !failures.iter().any(|failure| failure.path == [path.clone()]) => failures.push(ImportFailure::file(&[path], "file was not admitted; its placement or contents changed during import")),
                None => {}
            }
        }
        Ok(failures)
    }

    async fn publish_scan_changes(&self, previous: &mut i64) -> Result<(), LibraryError> {
        let current = self.database.run(move |database| database.scan_content_revision()).await?;
        if current != *previous {
            *previous = current;
            self.events.contents_changed();
        }
        Ok(())
    }
}

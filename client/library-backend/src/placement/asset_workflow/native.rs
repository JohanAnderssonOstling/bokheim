//! Database policy for pending native file changes and interrupted directory moves.

use super::{AssetStore, DatabaseClient, DirId, LibraryError};
use crate::placement::crosses_devices;
use content_address::BookId;
use library_database::NativeFileChange::{Materialize, Remove};
use library_database::{Database, DatabaseError, NativeFileWork, NativeFileWorkSnapshot, executor::run_blocking};
use library_files::asset_store::PreparedPlacement;
use library_model::{PublishedStagedBook, ROOT_DIR_ID};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::OwnedRwLockReadGuard;

struct PreparedFileWork {
    snapshot: NativeFileWorkSnapshot,
    files: VecDeque<PreparedPlacement>,
    publication: PublishedStagedBook,
    root_access: Arc<OwnedRwLockReadGuard<()>>,
}

/// Share folder staging and file planning between complete batches and local repairs.
pub(super) async fn reconcile_changes(storage: &AssetStore, database: &DatabaseClient, scope: Option<Vec<BookId>>, directories: &[DirId], completed: &mut Vec<BookId>) -> Result<Vec<DirId>, LibraryError> {
    let mut requested = directories.to_vec();
    if let Some(books) = scope.as_ref() {
        let books = books.clone();
        requested.extend(database.run(move |database| Ok(database.native_file_work(Some(&books))?.into_iter().filter_map(|work| if let Materialize(directory) = work.change { Some(directory) } else { None }).collect::<Vec<_>>())).await?);
    }
    requested.retain(|id| *id != ROOT_DIR_ID);
    requested.sort_unstable();
    requested.dedup();
    let directories = reconcile_directories(storage, database, &requested, scope.is_none()).await?;
    let changed_directories = directories.clone();
    let jobs = database
        .run(move |database| {
            let books = scope.map(|books| database.file_change_scope(books, changed_directories).map(|scope| scope.0)).transpose()?;
            database.native_file_work(books.as_deref())
        })
        .await?;
    reconcile_file_jobs(storage, database, jobs, completed).await?;
    Ok(directories)
}

/// The gate covers snapshots and publication. Hashing, copying and flushing
/// happen on the blocking executor with only owned filesystem inputs.
pub(super) async fn reconcile_file_jobs(storage: &AssetStore, database: &DatabaseClient, jobs: Vec<NativeFileWork>, completed: &mut Vec<BookId>) -> Result<(), LibraryError> {
    let mut failure = None;
    for work in jobs {
        let book = work.book_id;
        match apply_file_work(storage, database, work).await {
            Ok(()) => completed.push(book),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
        tokio::task::yield_now().await;
    }
    failure.map_or(Ok(()), Err)
}

async fn apply_file_work(storage: &AssetStore, database: &DatabaseClient, work: NativeFileWork) -> Result<(), LibraryError> {
    for copy_move in [false, true] {
        let plan = {
            let _publication = storage.lock_publication().await;
            let work = work.clone();
            // Capture placement facts under the gate; unrelated reading edits
            // must not invalidate prepared bytes.
            database
                .run(move |database| {
                    let Some(snapshot) = database.native_file_work_snapshot(work)? else { return Ok(None) };
                    if snapshot.staged_source {
                        return Ok(None);
                    }
                    let occupied = match &snapshot.work.change {
                        Materialize(directory) => database.shared_occupied_file_names(directory)?,
                        Remove(_) => Vec::new(),
                    };
                    Ok(Some((snapshot, occupied)))
                })
                .await?
        };
        let Some((snapshot, occupied)) = plan else { return Ok(()) };
        let assets = storage.clone();
        let root_access = Arc::new(assets.lock_root_shared().await);
        let mut prepared = run_blocking(move || prepare_file_work(&assets, snapshot, &occupied, copy_move, root_access)).await??;
        // Preparation drops its file leases before returning. Never wait for
        // the library gate while retaining a lease a foreground caller needs.
        let result = {
            let _publication = storage.lock_publication().await;
            publish_file_work(storage, database, &mut prepared).await
        };
        // A stale copy can contain an entire audiobook folder. Its temporary
        // files are removed on the blocking executor after releasing the gate.
        run_blocking(move || drop(prepared)).await?;
        match result {
            // A short rename cannot cross filesystems. Prepare a complete copy
            // outside the gate, retaining the old source until cleanup.
            Err(error) if !copy_move && crosses_devices(error.as_ref()) => continue,
            result => return result,
        }
    }
    unreachable!("the copy attempt returns its result")
}

/// Byte preparation owns its leases locally and never reads library state.
fn prepare_file_work(assets: &AssetStore, snapshot: NativeFileWorkSnapshot, occupied: &[String], copy_move: bool, root_access: Arc<OwnedRwLockReadGuard<()>>) -> Result<PreparedFileWork, LibraryError> {
    if !assets.root_available() {
        return Err(LibraryError::from("library storage is unavailable"));
    }
    let hash = snapshot.work.book_id;
    let _lease = assets.try_exclusive_lease(&hash)?.ok_or("book is in use; file changes will finish in the next batch")?;
    let mut retained = None;
    let mut path = snapshot.resolved_path.clone();
    let output = match &snapshot.work.change {
        Remove(_) if snapshot.staged_source || snapshot.live_book_paths.contains(&path) => None,
        Remove(_) => {
            if !snapshot.live_book_paths.is_empty() {
                retained = assets.prepare_retained_placement(&hash, &snapshot.live_book_paths)?;
                if retained.is_none() {
                    return Err(LibraryError::from("destination copy is not ready; the source file has been kept"));
                }
            }
            Some(assets.prepare_removal(&hash, &path)?)
        }
        Materialize(_) => {
            let name = snapshot.resolved_path.file_name();
            let requested = if name == "Untitled" { snapshot.book_paths.first().map(|source| source.file_name()).unwrap_or(name) } else { name };
            if requested != name {
                let chosen = library_model::unique_file_name(requested, occupied.iter().map(String::as_str));
                path = path.with_file_name(&chosen)?;
            }
            let mut alternatives = library_model::file_name_candidates(requested, occupied.iter().map(String::as_str).chain(std::iter::once(name)));
            while assets.placement_conflicts(&hash, &path)? {
                let chosen = alternatives.next().ok_or_else(|| LibraryError::from("no collision-free file name remains"))?;
                path = path.with_file_name(&chosen)?;
            }
            let sources = snapshot.movable_book_paths.iter().filter(|_| !copy_move);
            Some(assets.prepare_placement(&hash, &path, &snapshot.book_paths, sources)?.ok_or("local source files are unavailable; file changes will resume next batch")?)
        }
    };
    let retire = if matches!(snapshot.work.change, Materialize(_)) && !output.as_ref().is_some_and(PreparedPlacement::renames_source) {
        snapshot.previous_path.as_ref().filter(|old| *old != &path && !snapshot.live_book_paths.contains(old)).map(|old| assets.prepare_removal(&hash, old)).transpose()?
    } else {
        None
    };
    let physical_size_bytes = output.as_ref().map(PreparedPlacement::physical_size_bytes).transpose()?.flatten();
    let published = output.is_some();
    let files = [retained.filter(|_| published), output, retire].into_iter().flatten().collect();
    let publication = PublishedStagedBook { physical_size_bytes, name: path.file_name().to_owned(), relative_path: path.to_string(), published, fingerprint: None };
    Ok(PreparedFileWork { snapshot, files, publication, root_access })
}

/// Revalidate under the writer, then publish and record physical facts together.
async fn publish_file_work(assets: &AssetStore, database: &DatabaseClient, prepared: &mut PreparedFileWork) -> Result<(), LibraryError> {
    if !assets.root_available() {
        return Err(LibraryError::from("library storage is unavailable"));
    }
    let snapshot = &prepared.snapshot;
    let hash = snapshot.work.book_id;
    let _lease = assets.try_exclusive_lease(&hash)?.ok_or("book is in use; file changes will finish in the next batch")?;
    let mut files = std::mem::take(&mut prepared.files);
    let root_access = prepared.root_access.clone();
    let snapshot = snapshot.clone();
    let publication = prepared.publication.clone();
    let thumbnail_set_exists = assets.thumbnail_set_exists(&hash).await?;
    let (result, files) = database
        .run(move |database| {
            let _access = (root_access, _lease);
            let result = database.complete_native_file_change(snapshot, publication, thumbnail_set_exists, || PreparedPlacement::publish_all(&mut files).map_err(DatabaseError::from));
            Ok((result, files))
        })
        .await?;
    // The caller releases publication before dropping abandoned copies.
    prepared.files = files;
    result?;
    Ok(())
}

/// Remove purged folder trees after file replay has released their book paths.
pub(super) async fn purge_directories(storage: &AssetStore, database: &DatabaseClient, requested: Option<&[DirId]>) -> Result<(), LibraryError> {
    let mut failure = None;
    for (directory, relative) in database.run(move |database| database.pending_directory_purges()).await?.into_iter().filter(|(id, _)| requested.is_none_or(|requested| requested.contains(id))) {
        let assets = storage.clone();
        let root_access = assets.lock_root_shared().await;
        let result = async {
            let _publication = storage.lock_publication().await;
            if !database
                .run({
                    let relative = (&relative).to_owned();
                    move |database| database.directory_purge_ready(&directory, &relative)
                })
                .await?
            {
                return Ok::<(), LibraryError>(());
            }
            let path = relative.clone();
            run_blocking(move || {
                let _root = root_access;
                assets.purge_directory(directory, &path)
            })
            .await??;
            database.run(move |database| database.forget_purged_directory(&directory, &relative)).await?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            failure.get_or_insert(error);
        }
        tokio::task::yield_now().await;
    }
    failure.map_or(Ok(()), Err)
}

async fn materialize_directory(assets: &AssetStore, database: &DatabaseClient, id: DirId) -> Result<(), LibraryError> {
    if id == ROOT_DIR_ID {
        return Ok(());
    }
    if !assets.root_available() {
        return Err(LibraryError::from("library storage is unavailable"));
    }
    let Some(snapshot) = database.run(move |database| database.native_directory_snapshot(&id)).await? else { return Ok(()) };
    let prepared = assets.inspect_directory(snapshot.id, &snapshot.relative_path, snapshot.projected_path.as_deref(), &snapshot.name, &snapshot.sibling_names)?;
    let renamed_to = prepared.renamed_to().map(str::to_owned);
    database.run(move |database| database.complete_native_directory_change(snapshot, renamed_to.as_deref(), || prepared.publish().map_err(DatabaseError::from))).await?;
    Ok(())
}

/// Live snapshots include both paths; hidden folders retain only their physical location.
fn directory_paths(database: &Database, id: &DirId) -> Result<(Option<String>, Option<String>), DatabaseError> {
    match database.native_directory_snapshot(id)? {
        Some(snapshot) => Ok((Some(snapshot.relative_path), snapshot.projected_path)),
        None => Ok((None, database.native_directory_projected_path(id)?)),
    }
}

struct DirectoryChanges {
    roots: Vec<DirId>,
    recovery: Vec<DirId>,
    ordered: Vec<DirId>,
}

fn plan_directory_changes(database: &Database, requested: &[DirId], all: bool) -> Result<DirectoryChanges, DatabaseError> {
    let roots = database.native_directory_changes()?;
    let mut directories = roots.clone();
    directories.extend_from_slice(requested);
    directories.sort();
    directories.dedup();
    if !all {
        // Restrict interactive work to ancestors and intersecting physical
        // moves. A broken move in another subtree must not block imports.
        let mut paths = HashMap::new();
        for id in &directories {
            paths.insert(*id, directory_paths(database, id)?);
        }
        let overlaps = |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|suffix| suffix.starts_with('/')) || b.strip_prefix(a).is_some_and(|suffix| suffix.starts_with('/'));
        let mut selected = requested.iter().copied().collect::<HashSet<_>>();
        let mut pending = requested.to_vec();
        while let Some(id) = pending.pop() {
            for component in database.dir_path_components(&id)? {
                if selected.insert(component.id) {
                    pending.push(component.id);
                }
            }
            let Some((desired, old)) = paths.get(&id) else { continue };
            for (candidate, (candidate_desired, candidate_old)) in &paths {
                if [desired, old].into_iter().flatten().any(|path| [candidate_desired, candidate_old].into_iter().flatten().any(|other| overlaps(path, other))) && selected.insert(*candidate) {
                    pending.push(*candidate);
                }
            }
        }
        directories.retain(|id| selected.contains(id));
    }
    // Materialize effective parents first. In particular, lift a repaired
    // cycle root out of its old ancestor before moving that ancestor below it.
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for directory in &directories {
        for component in database.dir_path_components(directory)? {
            if seen.insert(component.id) {
                ordered.push(component.id);
            }
        }
    }
    // Hidden directories have no live ancestry, but interrupted physical
    // staging must still be recovered before permanent removal is replayed.
    let recovery = ordered.iter().copied().chain(directories.iter().copied().filter(|id| seen.insert(*id))).collect();
    let roots = roots.into_iter().filter(|id| directories.contains(id)).collect();
    Ok(DirectoryChanges { roots, recovery, ordered })
}

async fn stage_directory(assets: &AssetStore, database: &DatabaseClient, directory: DirId) -> Result<(), LibraryError> {
    let (desired, old) = database.run(move |database| directory_paths(database, &directory)).await?;
    if let Some(old) = old {
        if let Some(staged) = assets.stage_directory(directory, &old, desired.as_deref())? {
            database.run(move |database| database.record_native_directory_staging(&directory, &old, &staged)).await?;
        }
    }
    Ok(())
}

/// Release the gate after each directory. If a foreground edit or sync adds
/// directory work, restart staging before publishing further destinations:
/// otherwise a concurrent name swap could be mistaken for a foreign folder.
pub(super) async fn reconcile_directories(storage: &AssetStore, database: &DatabaseClient, requested: &[DirId], all: bool) -> Result<Vec<DirId>, LibraryError> {
    let mut changed = HashSet::new();
    'replan: loop {
        let (plan, revision) = {
            let _publication = storage.lock_publication().await;
            let requested = requested.to_vec();
            database.run(move |database| database.with_browse_snapshot(|| Ok((plan_directory_changes(database, &requested, all)?, database.native_directory_revision()?)))).await?
        };
        changed.extend(plan.roots);
        for (staging, directories) in [(true, plan.recovery), (false, plan.ordered)] {
            for directory in directories {
                {
                    let _publication = storage.lock_publication().await;
                    if database.run(move |database| database.native_directory_revision()).await? != revision {
                        continue 'replan;
                    }
                    if staging {
                        stage_directory(storage, database, directory).await?;
                    } else {
                        materialize_directory(storage, database, directory).await?;
                    }
                }
                tokio::task::yield_now().await;
            }
        }
        let _publication = storage.lock_publication().await;
        if database.run(move |database| database.native_directory_revision()).await? != revision {
            continue;
        }
        return Ok(changed.into_iter().collect());
    }
}

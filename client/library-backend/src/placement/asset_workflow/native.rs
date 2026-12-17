//! Database policy for pending native file changes and interrupted directory moves.

use super::{AssetStore, DirId, LibraryDatabase, LibraryError};
use crate::placement::crosses_devices;
use library_database::{
    executor::{run_blocking, storage_cleanup},
    Database, DatabaseError, NativeFileWorkSnapshot,
};
use library_files::asset_store::PreparedBook;
use library_model::ROOT_DIR_ID;
use std::collections::{HashMap, HashSet, VecDeque};

/// Prepare bytes outside the writer, then validate and record the whole book
/// in one admitted command. Completed physical steps survive a later failure.
pub(super) async fn apply_file_work(storage: &AssetStore, database: &LibraryDatabase, mut snapshot: NativeFileWorkSnapshot) -> Result<(), LibraryError> {
    for copy_move in [false, true] {
        let directories = snapshot.destinations.iter().map(|(directory, _)| *directory).collect::<Vec<_>>();
        let book = snapshot.book_id;
        let occupied = database.query(move |database| directories.iter().map(|directory| database.native_file_names(book, *directory)).collect::<Result<Vec<_>, _>>()).await?;
        let assets = storage.clone();
        let root = assets.lock_root_shared().await;
        let (prepared_snapshot, mut books, mut removals, root) = run_blocking(move || {
            if !assets.root_available() {
                return Err(LibraryError::from("library storage is unavailable"));
            }
            let mut books: VecDeque<PreparedBook> = VecDeque::new();
            for (index, ((_, relative), occupied)) in snapshot.destinations.iter().zip(&occupied).enumerate() {
                let movable = snapshot.removals.iter().filter(|source| !copy_move && index + 1 == snapshot.destinations.len() && !books.iter().any(|book| book.relative_path() == *source));
                let book = assets.prepare_placement(&snapshot.content, relative, occupied, &snapshot.book_paths, movable)?.ok_or("local source files are unavailable; file changes will resume next batch")?;
                books.push_back(book);
            }
            let removals = snapshot.removals.iter().map(|path| Ok((path.clone(), assets.prepare_removal(&snapshot.content, path)?))).collect::<Result<Vec<_>, LibraryError>>()?;
            Ok((snapshot, books, removals, root))
        })
        .await??;
        let assets = storage.clone();
        let result = database
            .run(move |database| {
                let result = (|| {
                    if !assets.root_available() {
                        return Err(LibraryError::from("library storage is unavailable"));
                    }
                    database.complete_native_file_changes(
                        prepared_snapshot,
                        |occupied| {
                            let mut book = books.pop_front().expect("prepared book publication");
                            let result = book.publish(&assets, occupied).map_err(DatabaseError::from);
                            storage_cleanup(move || drop(book));
                            result
                        },
                        |path| {
                            let index = removals.iter().position(|(relative, _)| relative == path).expect("prepared book removal");
                            removals.remove(index).1.publish().map_err(DatabaseError::from)
                        },
                    )
                })();
                storage_cleanup(move || {
                    let _root = root;
                    drop((books, removals));
                });
                result
            })
            .await;
        match result {
            // A short rename cannot cross filesystems. Keep any completed
            // copies, then prepare the remaining bytes outside the worker.
            Err(error) if !copy_move && crosses_devices(error.as_ref()) => {
                let Some(current) = database.query(move |database| database.native_file_work_snapshot(book)).await? else { return Ok(()) };
                snapshot = current;
            }
            result => return result,
        }
    }
    unreachable!("the copy attempt returns its result")
}

/// Remove purged folder trees after file replay has released their book paths.
pub(super) async fn purge_directories(storage: &AssetStore, database: &LibraryDatabase, requested: Option<&[DirId]>) -> Result<(), LibraryError> {
    let mut failure = None;
    for (directory, relative) in database.query(move |database| database.pending_directory_purges()).await?.into_iter().filter(|(id, _)| requested.is_none_or(|requested| requested.contains(id))) {
        let assets = storage.clone();
        let root = assets.lock_root_shared().await;
        let result = database
            .run(move |database| {
                let _root = root;
                database.complete_directory_purge(directory, &relative, || assets.purge_directory(directory, &relative).map_err(DatabaseError::from))
            })
            .await;
        if let Err(error) = result {
            failure.get_or_insert(error);
        }
        tokio::task::yield_now().await;
    }
    failure.map_or(Ok(()), Err)
}

fn materialize_directory(assets: &AssetStore, database: &Database, id: DirId, recreate_missing: bool) -> Result<(), LibraryError> {
    if id == ROOT_DIR_ID {
        return Ok(());
    }
    if !assets.root_available() {
        return Err(LibraryError::from("library storage is unavailable"));
    }
    database.materialize_native_directory(id, |snapshot| {
        let (name, publish) = assets.prepare_directory(snapshot.id, &snapshot.relative_path, snapshot.projected_path.as_deref(), &snapshot.name, &snapshot.sibling_names, recreate_missing)?;
        Ok((name, || publish().map_err(DatabaseError::from)))
    })
}

struct DirectoryChanges {
    roots: Vec<DirId>,
    recovery: Vec<DirId>,
    ordered: Vec<DirId>,
    recreate: HashSet<DirId>,
}

fn plan_directory_changes(database: &Database, requested: &[DirId], all: bool, recreate_missing: bool) -> Result<DirectoryChanges, DatabaseError> {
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
            paths.insert(*id, database.native_directory_paths(id)?);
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
    let mut recreate = HashSet::new();
    let mut seen = HashSet::new();
    for directory in &directories {
        for component in database.dir_path_components(directory)? {
            if recreate_missing && requested.contains(directory) {
                recreate.insert(component.id);
            }
            if seen.insert(component.id) {
                ordered.push(component.id);
            }
        }
    }
    // Hidden directories have no live ancestry, but interrupted physical
    // staging must still be recovered before permanent removal is replayed.
    let recovery = ordered.iter().copied().chain(directories.iter().copied().filter(|id| seen.insert(*id))).collect();
    let roots = roots.into_iter().filter(|id| directories.contains(id)).collect();
    Ok(DirectoryChanges { roots, recovery, ordered, recreate })
}

/// Release the gate after each directory. If a foreground edit or sync adds
/// directory work, restart staging before publishing further destinations:
/// otherwise a concurrent name swap could be mistaken for a foreign folder.
pub(super) async fn reconcile_directories(storage: &AssetStore, database: &LibraryDatabase, requested: &[DirId], all: bool, recreate_missing: bool) -> Result<Vec<DirId>, LibraryError> {
    let mut changed = HashSet::new();
    'replan: loop {
        let (plan, revision) = {
            let requested = requested.to_vec();
            database.query(move |database| database.with_read_snapshot(|| Ok((plan_directory_changes(database, &requested, all, recreate_missing)?, database.native_directory_revision()?)))).await?
        };
        changed.extend(plan.roots);
        for (staging, directories) in [(true, plan.recovery), (false, plan.ordered)] {
            for directory in directories {
                let recreate_missing = plan.recreate.contains(&directory);
                let assets = storage.clone();
                let unchanged = database
                    .run(move |database| {
                        if database.native_directory_revision()? != revision {
                            return Ok(false);
                        }
                        if staging {
                            database.stage_native_directory(directory, |old, desired| assets.stage_directory(directory, old, desired).map_err(DatabaseError::from))?;
                        } else {
                            materialize_directory(&assets, database, directory, recreate_missing)?;
                        }
                        Ok(true)
                    })
                    .await?;
                if !unchanged {
                    continue 'replan;
                }
                tokio::task::yield_now().await;
            }
        }
        if database.query(move |database| database.native_directory_revision()).await? != revision {
            continue;
        }
        return Ok(changed.into_iter().collect());
    }
}

//! The stored collection: placements, discovery, physical paths.
use crate::transactions::WriteTransaction;
use library_model::{portable_name_key, unique_file_name, unique_folder_name};

use crate::SqlParam;
use crate::import::ImportCommit;
#[cfg(feature = "scanner")]
use crate::import::{ImportContext, admit_import};
use crate::native::observations::forget_file;
use crate::projection::place_book;
#[cfg(feature = "scanner")]
use crate::query_methods::{fingerprint_column, optional_blob_column};
use crate::query_methods::{first_column, optional_text_column, query_last, query_rows, text_column, try_for_each_row};
pub(crate) use crate::shared_sql::SharedSql;
#[cfg(feature = "scanner")]
use crate::sync::apply::registers::canonical_body;
use crate::sync::apply::registers::record_local;
#[cfg(feature = "scanner")]
use crate::sync::parse_uuid_column;
#[cfg(feature = "scanner")]
use crate::transfer::ImportedBook;
use book_inspection_contract::CachedPdfReader;
use book_model::PdfReaderMetadata;
#[cfg(feature = "scanner")]
use client_platform_runtime::profiling::ProfileSpan;
use content_address::ContentHash;
#[cfg(feature = "scanner")]
use library_replica::BookAddition;
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
// ---- placements ----
// Directory and physical book-placement persistence: moves, copies, and the
// Trash lifecycle (trash/restore/purge) for both books and folders.

pub(crate) use crate::{Database, DatabaseError};
pub(crate) use content_address::BookId;
pub(crate) use include_sqlite_sql::include_sql;
#[cfg(feature = "scanner")]
use library_model::PublishedStagedBook;
#[cfg(feature = "scanner")]
use library_model::ROOT_DIR_ID;
pub(crate) use library_model::{Dir, DirId, FileName, LibraryFolderDestination, LibraryTrashView, RelativeBookPath, TrashedBook, TrashedFolder};
use library_replica::storage;
pub(crate) use library_replica::{DirectoryLifecycleState, LibraryStateEntry};
pub(crate) use rusqlite::OptionalExtension;
pub(crate) use std::collections::HashSet;
#[cfg(feature = "scanner")]
use sync_common::StateKey;

/// A physical directory observed on disk, with parents before children in a batch.
#[derive(Clone, Debug)]
pub struct CreatedDirectory {
    pub id: DirId,
    pub parent_id: DirId,
    pub name: String,
    pub relative_path: String,
}

pub(crate) fn parse_dir_id(raw: &str) -> Result<DirId, DatabaseError> {
    DirId::parse_str(raw).map_err(DatabaseError::from)
}

/// Read command preconditions from canonical registers, never placeholder defaults.
#[derive(Default)]
pub(crate) struct CanonicalDirectory {
    pub(crate) name: Option<FileName>,
    pub(crate) parent: Option<DirId>,
    pub(crate) lifecycle: Option<DirectoryLifecycleState>,
}

pub(crate) fn canonical_directory(connection: &rusqlite::Connection, id: &DirId) -> Result<CanonicalDirectory, DatabaseError> {
    let mut state = CanonicalDirectory::default();

    for row in query_rows(|callback| connection.directory_read_sync_state_version_body(&(id.to_string()), callback), |row| row.get::<_, Vec<u8>>(0))? {
        match storage::decode(&row)? {
            LibraryStateEntry::DirectoryName { name, .. } => state.name = Some(name),
            LibraryStateEntry::DirectoryParent { parent_id, .. } => state.parent = Some(parent_id),
            LibraryStateEntry::DirectoryLifecycle { value, .. } => state.lifecycle = Some(value),
            _ => return Err(DatabaseError::from("invalid canonical directory state")),
        }
    }
    Ok(state)
}

pub(crate) fn book_is_trashed(connection: &rusqlite::Connection, book_id: &BookId) -> Result<bool, DatabaseError> {
    Ok(connection.placements_book_is_trashed(book_id, |row| row.get(0))?)
}

pub(crate) fn restore_placement_candidates(connection: &rusqlite::Connection, book_id: &BookId) -> Result<Vec<(String, String)>, DatabaseError> {
    let mut placements = Vec::new();
    connection.restore_book_record_with_parent_select_2(book_id, |row| {
        placements.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
        Ok(())
    })?;
    if placements.is_empty() {
        // A restore with no remaining membership explicitly creates a root
        // placement. Planning is read-only; commit revalidates these candidates.
        connection.restore_book_fallback_name(book_id, |row| {
            placements.push((library_model::ROOT_DIR_ID.to_string(), row.get::<_, String>(0)?));
            Ok(())
        })?;
    }
    Ok(placements)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirPathComponent {
    pub id: DirId,
    pub name: FileName,
}

/// One step of a book restore: a live flag snapshot for
/// every directory the walk would visit, starting at the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreAncestor {
    pub id: DirId,
    pub live: bool,
}

/// Database ancestry used to choose a live folder when restoring a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlacement {
    /// Retained folder, or ROOT_DIR_ID as an explicit creation candidate when
    /// the book has no remaining placements. Planning does not create it.
    pub original: DirId,
    pub file_name: String,
    pub ancestry: Vec<RestoreAncestor>,
}

/// Folder and placement paths resolved together for one operation.
pub(crate) struct FolderPaths<'c> {
    pub(crate) connection: &'c Connection,
    pub(crate) folders: HashMap<DirId, Option<String>>,
    complete: bool,
}

impl<'c> FolderPaths<'c> {
    pub(crate) fn new(connection: &'c Connection) -> Self {
        Self { connection, folders: HashMap::new(), complete: false }
    }

    /// Resolve selected folders and shared ancestors together.
    pub(crate) fn for_directories<'d>(connection: &'c Connection, directories: impl IntoIterator<Item = &'d str>) -> Result<Self, DatabaseError> {
        let distinct = directories.into_iter().collect::<HashSet<_>>();
        let ids = distinct.into_iter().map(parse_dir_id).collect::<Result<HashSet<_>, _>>()?;
        if ids.is_empty() {
            return Ok(Self::new(connection));
        }
        let json = serde_json::to_string(&ids)?;
        Self::batch(connection, &json, "[]")
    }

    /// Resolve the placement folders for a bounded page without buffering placements.
    pub(crate) fn for_books(connection: &'c Connection, books: &str) -> Result<Self, DatabaseError> {
        Self::batch(connection, "[]", books)
    }

    fn batch(connection: &'c Connection, directories: &str, books: &str) -> Result<Self, DatabaseError> {
        let root = library_model::ROOT_DIR_ID;
        let mut folders = HashMap::new();
        try_for_each_row(
            |read| connection.directory_selected_paths(directories, books, &root.to_string(), read),
            |row| {
                let id = parse_dir_id(text_column(row, 0)?)?;
                if let Some(parent) = optional_text_column(row, 1)? {
                    parse_dir_id(parent)?;
                    text_column(row, 2)?;
                }
                folders.insert(id, row.get(3)?);
                Ok(())
            },
        )?;
        // Direct root lookups remain valid before its row has been created.
        folders.insert(root, Some(String::new()));
        Ok(Self { connection, folders, complete: false })
    }

    /// Resolve the complete live tree in one recursive query for inventories.
    pub(crate) fn all(connection: &'c Connection) -> Result<Self, DatabaseError> {
        let root = library_model::ROOT_DIR_ID;
        let mut folders = HashMap::new();
        try_for_each_row(
            |read| connection.directory_all_live_paths(&root.to_string(), read),
            |row| {
                folders.insert(parse_dir_id(text_column(row, 0)?)?, Some(row.get::<_, String>(1)?));
                Ok(())
            },
        )?;
        folders.insert(root, Some(String::new()));
        Ok(Self { connection, folders, complete: true })
    }

    pub(crate) fn folder(&mut self, id: &str) -> Result<Option<&str>, DatabaseError> {
        let id = parse_dir_id(id)?;
        if !self.folders.contains_key(&id) {
            let path = if self.complete { None } else { directory_relative_path(self.connection, &id)? };
            self.folders.insert(id, path);
        }
        Ok(self.folders[&id].as_deref())
    }

    pub(crate) fn placement(&mut self, id: &str, name: &str) -> Result<Option<RelativeBookPath>, DatabaseError> {
        self.folder(id)?.map(|folder| stored_placement_path(folder, name)).transpose()
    }
}

/// Stored folder and file names must still form a path inside the library.
pub(crate) fn stored_book_path(value: &str) -> Result<RelativeBookPath, DatabaseError> {
    RelativeBookPath::parse(value).map_err(|error| DatabaseError::from(format!("stored book path {value:?} is not readable: {error}")))
}

pub(crate) fn validate_stored_book_path(value: &str) -> Result<(), DatabaseError> {
    RelativeBookPath::validate(value).map_err(|error| DatabaseError::from(format!("stored book path {value:?} is not readable: {error}")))
}

pub(crate) fn validate_stored_placement(folder: &str, file_name: &str) -> Result<(), DatabaseError> {
    RelativeBookPath::validate_in_folder(folder, file_name).map_err(|error| {
        let path = format!("{folder}/{file_name}");
        DatabaseError::from(format!("stored book path {path:?} is not readable: {error}"))
    })
}

/// An empty folder denotes the library root.
pub(crate) fn stored_placement_path(folder: &str, file_name: &str) -> Result<RelativeBookPath, DatabaseError> {
    stored_book_path(&format!("{folder}/{file_name}"))
}

pub(crate) fn stored_book_path_column(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<RelativeBookPath> {
    stored_book_path(&row.get::<_, String>(column)?).map_err(|error| crate::sync::invalid_text_column(column, error.to_string()))
}

/// Folders reached from `roots` one level per query, roots included.
/// Child queries take a JSON list of parents and return their children.
/// Each folder is visited once, so an ancestry loop cannot walk forever.
pub(crate) fn walk_down(connection: &rusqlite::Connection, roots: Vec<String>, trashed_only: bool) -> Result<Vec<String>, DatabaseError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut folders: Vec<String> = roots.into_iter().filter(|root| seen.insert(root.clone())).collect();
    let mut level_start = 0;
    while level_start < folders.len() {
        let level_end = folders.len();
        let parents = serde_json::to_string(&folders[level_start..level_end])?;
        let children = query_rows(|callback| if trashed_only { connection.directory_trashed_children(&parents, callback) } else { connection.directory_children(&parents, callback) }, |row| row.get::<_, String>(0))?;
        folders.extend(children.into_iter().filter(|child| seen.insert(child.clone())));
        level_start = level_end;
    }
    Ok(folders)
}

/// Folders with queued physical work, and every folder below them: a book in
/// any of them may be about to move on disk.
pub(crate) fn pending_work_directories(connection: &rusqlite::Connection) -> Result<Vec<String>, DatabaseError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let roots = query_rows(|callback| connection.directory_work_roots(callback), |row| row.get::<_, String>(0))?;
        walk_down(connection, roots, false)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = connection;
        Ok(Vec::new())
    }
}

/// Trashed folders below `roots`, following each folder's remembered original
/// parent so folders hidden from the display tree still come along.
pub(crate) fn trashed_subtree(connection: &rusqlite::Connection, roots: Vec<String>) -> Result<Vec<String>, DatabaseError> {
    let roots = serde_json::to_string(&roots)?;
    let roots = query_rows(|callback| connection.directory_trashed_roots(&roots, callback), |row| row.get::<_, String>(0))?;
    walk_down(connection, roots, true)
}

/// Materialized paths first, then the book's live placements.
pub(crate) fn book_paths_in(connection: &rusqlite::Connection, hash: &BookId) -> Result<Vec<RelativeBookPath>, DatabaseError> {
    let mut paths = query_rows(|read| connection.book_projection_paths(hash, read), |row| stored_book_path_column(row, 0))?;
    paths.extend(live_book_placements_in(connection, hash)?.into_iter().map(|(_, _, path, _)| path));
    Ok(paths)
}

/// Resolve live destinations once, retaining their names and local availability.
pub(crate) fn live_book_placements_in(connection: &rusqlite::Connection, hash: &BookId) -> Result<Vec<(String, String, RelativeBookPath, bool)>, DatabaseError> {
    let placements = query_rows(|read| connection.shared_live_book_placements(hash, read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)))?;
    let mut resolver = FolderPaths::for_directories(connection, placements.iter().map(|(id, _, _)| id.as_str()))?;
    let mut paths = Vec::new();
    for (directory, name, downloaded) in placements {
        if let Some(path) = resolver.placement(&directory, &name)? {
            paths.push((directory, name, path, downloaded));
        }
    }
    Ok(paths)
}

/// Resolve the folder names and book together under one statement's snapshot.
pub(crate) fn book_at_path(connection: &rusqlite::Connection, relative_path: &str) -> Result<Option<(BookId, DirId, String)>, DatabaseError> {
    let Some((folders, file_name)) = relative_path.strip_prefix('/').and_then(|path| path.rsplit_once('/').or(Some(("", path)))) else {
        return Ok(None);
    };
    let folders = serde_json::to_string(&folders.split('/').filter(|name| !name.is_empty()).collect::<Vec<_>>())?;
    let book = query_last(|read| connection.book_at_path(&folders, file_name, &library_model::ROOT_DIR_ID.to_string(), read), |row| Ok((row.get::<_, BookId>(0)?, row.get::<_, String>(1)?)))?;
    book.map(|(hash, directory)| Ok((hash, parse_dir_id(&directory)?, file_name.to_owned()))).transpose()
}

/// Whether `directory` is `folder` or one of its ancestors, following current
/// parents through deleted folders too. A move that answers yes closes a loop.
pub(crate) fn is_ancestor_or_self(connection: &rusqlite::Connection, directory: &str, folder: &str) -> Result<bool, DatabaseError> {
    let root = library_model::ROOT_DIR_ID.to_string();
    let mut current = folder.to_owned();
    let mut seen = HashSet::new();
    while seen.insert(current.clone()) {
        if current == directory {
            return Ok(true);
        }
        if current == root {
            break;
        }
        let Some(parent) = connection.directory_any_parent(&(&current), |row| row.get::<_, String>(0)).optional()? else { break };
        current = parent;
    }
    Ok(false)
}

pub(crate) fn directory_exists_in(connection: &rusqlite::Connection, directory_id: &str) -> Result<bool, DatabaseError> {
    Ok(connection.placements_live_directory_exists(directory_id, |row| row.get(0))?)
}

pub(crate) fn validate_library_directory_name(name: &str) -> Result<(), DatabaseError> {
    if name.starts_with('.') {
        return Err(DatabaseError::from("dot-prefixed library directories are unsupported"));
    }
    Ok(())
}

/// Live database names reserved in a destination. Physical collisions are
/// checked separately by the file store.
pub(crate) fn occupied_file_names_in(connection: &rusqlite::Connection, destination: &str) -> Result<Vec<String>, DatabaseError> {
    Ok(query_rows(|read| connection.shared_occupied_file_names(destination, read), |row| row.get::<_, String>(0))?)
}

/// The filename of a live placement, or `None` when it is absent.
pub(crate) fn live_file_name(connection: &rusqlite::Connection, directory: &DirId, hash: &BookId) -> Result<Option<String>, DatabaseError> {
    Ok(first_column::<String>(|read| connection.placements_live_file_name(&directory.to_string(), hash, read))?)
}

pub(crate) fn choose_move_folder_name(connection: &rusqlite::Connection, parent: &str, excluded: &str, requested: &str) -> Result<String, DatabaseError> {
    for number in 1..=8 {
        let candidate = if number == 1 { library_model::project_folder_name(requested) } else { library_model::numbered_folder_name(requested, number) };
        if !connection.placements_folder_name_occupied(parent, &portable_name_key(&candidate), excluded, |row| row.get::<_, bool>(0))? {
            return Ok(candidate);
        }
    }
    let names = query_rows(|read| connection.placements_sibling_folder_names(parent, excluded, read), |row| row.get::<_, String>(0))?;
    Ok(unique_folder_name(requested, names.iter().map(String::as_str)))
}

/// Records this directory into `dir`, validating it is neither the root nor
/// its own ancestor.
pub(crate) fn upsert_dir(transaction: &WriteTransaction<'_>, dir_id: &DirId, parent_id: &DirId, name: &str) -> Result<(), DatabaseError> {
    record_directory(transaction, dir_id, parent_id, name)?;
    transaction.project()
}

fn record_directory(transaction: &WriteTransaction<'_>, dir_id: &DirId, parent_id: &DirId, name: &str) -> Result<(), DatabaseError> {
    if *dir_id == library_model::ROOT_DIR_ID {
        return Err(DatabaseError::from("the root directory is reserved"));
    }
    if dir_id == parent_id {
        return Err(DatabaseError::from("a directory cannot be its own parent"));
    }
    let closes_cycle = is_ancestor_or_self(transaction, &dir_id.to_string(), &parent_id.to_string())?;
    if closes_cycle {
        return Err(DatabaseError::from("directory move would create a cycle"));
    }
    record_local(transaction, LibraryStateEntry::DirectoryName { dir_id: *dir_id, name: name.to_owned() })?;
    record_local(transaction, LibraryStateEntry::DirectoryParent { dir_id: *dir_id, parent_id: *parent_id })?;
    record_local(transaction, LibraryStateEntry::DirectoryLifecycle { dir_id: *dir_id, value: DirectoryLifecycleState::Present })?;
    Ok(())
}

/// Stage batch edges for child validation, then force display reconciliation
/// even when record_local found an unchanged canonical winner.
fn stage_directory(transaction: &WriteTransaction<'_>, id: &DirId, parent: &DirId, name: &str, hidden: bool) -> Result<(), DatabaseError> {
    transaction.execute(
        "INSERT INTO dir(id,parent_id,name,deleted_at) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id,name=excluded.name,deleted_at=excluded.deleted_at",
        (id.to_string(), parent.to_string(), name, hidden.then_some(1i64)),
    )?;
    transaction.mark_projection("directory_parent", &sync_common::StateKey::Text(id.to_string()), "", None);
    Ok(())
}

/// The relative path a live directory would materialize at, or `None` when
/// it is not reachable from the library root.
pub(crate) fn directory_relative_path(connection: &rusqlite::Connection, dir_id: &DirId) -> Result<Option<String>, DatabaseError> {
    if *dir_id == library_model::ROOT_DIR_ID {
        return Ok(Some(String::new()));
    }
    Ok(FolderPaths::batch(connection, &serde_json::to_string(&[dir_id])?, "[]")?.folders.remove(dir_id).flatten())
}

/// Preserves upload provenance across a metadata-only copy/move. No upload work.
pub(crate) fn copy_book_baseline(transaction: &WriteTransaction<'_>, source: &DirId, destination: &DirId, hash: &BookId) -> Result<(), DatabaseError> {
    transaction.placements_copy_book_baseline(&source.to_string(), &destination.to_string(), hash)?;
    Ok(())
}

pub(crate) fn can_recover_import_directory(connection: &rusqlite::Connection, id: DirId) -> Result<bool, DatabaseError> {
    let exists: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM dir WHERE id=?1)", [id.to_string()], |row| row.get(0))?;
    if exists {
        return Ok(false);
    }
    let state = canonical_directory(connection, &id)?;
    Ok(state.name.is_none() && state.parent.is_none() && state.lifecycle.is_none())
}

pub(crate) fn register_created_directories(transaction: &WriteTransaction<'_>, directories: &[CreatedDirectory]) -> Result<Vec<Dir>, DatabaseError> {
    use crate::native::NativeFileWorkSql;
    let mut result = Vec::new();
    for CreatedDirectory { id, parent_id, name, relative_path: path } in directories {
        validate_library_directory_name(name)?;
        if !directory_exists_in(transaction, &parent_id.to_string())? {
            return Err(DatabaseError::from("parent directory does not exist"));
        }
        let parent = directory_relative_path(transaction, parent_id)?.ok_or_else(|| DatabaseError::from("parent directory has no path"))?;
        let expected = if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") };
        if path != &expected || choose_move_folder_name(transaction, &parent_id.to_string(), &id.to_string(), name)? != *name {
            return Err(DatabaseError::from("folder destination changed during creation"));
        }
        record_directory(transaction, id, parent_id, name)?;
        // Seed the validated display so later children in this batch can resolve
        // their parent. Canonical projection runs once after the entire batch.
        stage_directory(transaction, id, parent_id, name, false)?;
        transaction.native_set_directory_projection(&id.to_string(), &format!("/{}", path.trim_start_matches('/')))?;
        result.push(Dir::new(*id, name.to_owned(), 0, 0));
    }
    transaction.project()?;
    Ok(result)
}

impl Database {
    pub fn dir_path_components(&self, directory_id: &DirId) -> Result<Vec<DirPathComponent>, DatabaseError> {
        let requested = serde_json::to_string(&[directory_id])?;
        let mut components = Vec::new();
        try_for_each_row(
            |read| self.connection.directory_selected_paths(&requested, "[]", &library_model::ROOT_DIR_ID.to_string(), read),
            |row| {
                if let Some(depth) = row.get::<_, Option<i64>>(4)?.filter(|depth| *depth > 0) {
                    components.push((depth, DirPathComponent { id: parse_dir_id(text_column(row, 0)?)?, name: row.get(2)? }));
                }
                Ok(())
            },
        )?;
        components.sort_unstable_by_key(|(depth, _)| *depth);
        Ok(components.into_iter().map(|(_, component)| component).collect())
    }

    /// A destination is usable only when its complete ancestry is live and rooted.
    pub fn is_live_destination(&self, directory: &DirId) -> Result<bool, DatabaseError> {
        Ok(directory_relative_path(&self.connection, directory)?.is_some())
    }

    /// The live folder in `parent_id` that a folder named `name` would
    /// collide with, if any.
    pub fn child_directory(&self, parent_id: &DirId, name: &str) -> Result<Option<DirId>, DatabaseError> {
        let child = first_column::<String>(|read| self.connection.placements_child_directory(&parent_id.to_string(), name, read))?;
        child.as_deref().map(parse_dir_id).transpose()
    }

    /// Reuse or create a selected tree in one transaction, projecting once.
    /// Invalid child names fail individually; database errors roll back the batch.
    pub fn import_directories(&self, parent: DirId, name: Option<String>, mut paths: Vec<Vec<String>>) -> Result<(HashMap<Vec<String>, DirId>, Vec<(Vec<String>, DatabaseError)>), DatabaseError> {
        paths.sort_unstable();
        paths.dedup();
        self.write(|tx| {
            directory_relative_path(tx, &parent)?.ok_or_else(|| DatabaseError::from("import destination no longer exists"))?;
            let create = |parent: DirId, name: &str| -> Result<DirId, DatabaseError> {
                if let Some(id) = first_column::<String>(|read| tx.placements_child_directory(&parent.to_string(), name, read))? {
                    return parse_dir_id(&id);
                }
                let id = DirId::new_v4();
                record_directory(tx, &id, &parent, name)?;
                // Expose earlier parents to subsequent lookups and cycle checks.
                stage_directory(tx, &id, &parent, name, false)?;
                Ok(id)
            };
            let validate = |name: &str| -> Result<String, DatabaseError> {
                let name = library_model::filenames::validate_component(name.trim())?;
                validate_library_directory_name(&name)?;
                Ok(name)
            };
            let root = match name {
                Some(name) => create(parent, &validate(&name)?)?,
                None => parent,
            };
            let mut directories = HashMap::from([(Vec::new(), root)]);
            let mut failures = Vec::new();
            for path in paths {
                let Some((name, parent_path)) = path.split_last() else { continue };
                let Some(parent) = directories.get(parent_path).copied() else {
                    failures.push((path, DatabaseError::from("parent folder could not be imported")));
                    continue;
                };
                let name = match validate(name) {
                    Ok(name) => name,
                    Err(error) => {
                        failures.push((path, error));
                        continue;
                    }
                };
                directories.insert(path, create(parent, &name)?);
            }
            tx.project()?;
            Ok((directories, failures))
        })
    }

    /// Whether the folder already holds a live book under this file name,
    /// compared as file name collisions are.
    pub fn has_book_named(&self, dir_id: &DirId, file_name: &str) -> Result<bool, DatabaseError> {
        Ok(self.connection.placements_has_book_named(&dir_id.to_string(), file_name, |row| row.get(0))?)
    }

    /// Creates and validates a synchronized directory with a fresh id in one
    /// transaction.
    pub fn create_directory(&self, parent_id: &DirId, name: &FileName) -> Result<Dir, DatabaseError> {
        self.create_directory_with_id(&DirId::new_v4(), parent_id, name)
    }

    /// Creates and validates a synchronized directory in one transaction.
    /// An import job may retry the same directory id after losing its worker.
    pub fn create_directory_with_id(&self, dir_id: &DirId, parent_id: &DirId, name: &FileName) -> Result<Dir, DatabaseError> {
        validate_library_directory_name(name)?;
        self.write(|transaction| {
            if *dir_id == library_model::ROOT_DIR_ID {
                return Err(DatabaseError::from("the library root cannot be created"));
            }
            let state = canonical_directory(transaction, dir_id)?;
            if state.name.as_ref().is_some_and(|existing| existing != name) || state.parent.is_some_and(|existing| existing != *parent_id) || state.lifecycle.is_some_and(|existing| existing != DirectoryLifecycleState::Present) {
                return Err(DatabaseError::from("import directory was changed or deleted"));
            }
            if state.name.is_none() || state.parent.is_none() || state.lifecycle.is_none() {
                if !directory_exists_in(transaction, &parent_id.to_string())? {
                    return Err(DatabaseError::from(format!("parent directory does not exist: {parent_id}")));
                }
                let missing = [
                    state.name.is_none().then(|| LibraryStateEntry::DirectoryName { dir_id: *dir_id, name: name.clone() }),
                    state.parent.is_none().then_some(LibraryStateEntry::DirectoryParent { dir_id: *dir_id, parent_id: *parent_id }),
                    state.lifecycle.is_none().then_some(LibraryStateEntry::DirectoryLifecycle { dir_id: *dir_id, value: DirectoryLifecycleState::Present }),
                ];
                for body in missing.into_iter().flatten() {
                    record_local(transaction, body)?;
                }
            }
            transaction.project()?;
            directory_relative_path(transaction, dir_id)?.ok_or_else(|| DatabaseError::from("created directory has no path"))?;
            let projected_name = transaction.directory_projected_name(&(dir_id.to_string()), |row| row.get::<_, String>(0))?;
            Ok(Dir::new(*dir_id, projected_name, 0, 0))
        })
    }

    /// Plan a new local folder without writing an intent to SQLite.
    pub fn directory_creation_path(&self, parent_id: &DirId, name: &str) -> Result<(String, String), DatabaseError> {
        validate_library_directory_name(name)?;
        if !directory_exists_in(&self.connection, &parent_id.to_string())? {
            return Err(DatabaseError::from("parent directory does not exist"));
        }
        let parent = directory_relative_path(&self.connection, parent_id)?.ok_or_else(|| DatabaseError::from("parent directory has no path"))?;
        let chosen = choose_move_folder_name(&self.connection, &parent_id.to_string(), "", name)?;
        let path = if parent.is_empty() { chosen.clone() } else { format!("{parent}/{chosen}") };
        Ok((chosen, path))
    }

    /// Register a folder already created on disk, including its projection.
    /// A crash before this commit is recovered by filesystem discovery.
    pub fn register_created_directory(&self, id: &DirId, parent_id: &DirId, name: &str, path: &str) -> Result<Dir, DatabaseError> {
        self.register_created_directories(&[CreatedDirectory { id: *id, parent_id: *parent_id, name: name.to_owned(), relative_path: path.to_owned() }])?.pop().ok_or_else(|| DatabaseError::from("created directory was not registered"))
    }

    /// Register an already-durable tree, parents before children, in one commit.
    pub fn register_created_directories(&self, directories: &[CreatedDirectory]) -> Result<Vec<Dir>, DatabaseError> {
        if directories.is_empty() {
            return Ok(Vec::new());
        }
        self.write(|transaction| register_created_directories(transaction, directories))
    }

    /// Unregistered filesystem markers can recover an interrupted Copy batch.
    /// Never adopt an identity already known here, including hidden or purged folders.
    pub fn can_recover_import_directory(&self, id: DirId) -> Result<bool, DatabaseError> {
        can_recover_import_directory(&self.connection, id)
    }

    /// Resolve one live destination by identity without listing the library tree.
    pub fn folder_destination(&self, id: &DirId) -> Result<Option<LibraryFolderDestination>, DatabaseError> {
        let Some(path) = directory_relative_path(&self.connection, id)? else { return Ok(None) };
        let row = self.connection.query_row("SELECT parent_id,name FROM dir WHERE id=?1 AND deleted_at IS NULL", [id.to_string()], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).optional()?;
        row.map(|(parent, label)| {
            Ok(LibraryFolderDestination { id: *id, parent_id: if *id == library_model::ROOT_DIR_ID { None } else { Some(parse_dir_id(&parent)?) }, label, path: if path.is_empty() { "Library".into() } else { format!("Library/{path}") } })
        })
        .transpose()
    }

    pub fn folder_destinations(&self) -> Result<Vec<LibraryFolderDestination>, DatabaseError> {
        let root = library_model::ROOT_DIR_ID;
        let root_id = root.to_string();
        let mut destinations = vec![LibraryFolderDestination { id: root, parent_id: None, label: "Library".to_owned(), path: "Library".to_owned() }];
        try_for_each_row(
            |read| self.connection.directory_folder_destinations(&root_id, read),
            |row| {
                let id = text_column(row, 0)?;
                if id != root_id {
                    destinations.push(LibraryFolderDestination { id: parse_dir_id(id)?, parent_id: Some(parse_dir_id(text_column(row, 2)?)?), label: row.get(3)?, path: row.get(1)? });
                }
                Ok(())
            },
        )?;
        destinations[1..].sort_by(|left, right| portable_name_key(&left.path).cmp(&portable_name_key(&right.path)).then_with(|| left.id.cmp(&right.id)));
        Ok(destinations)
    }

    pub fn move_directory(&self, directory_id: &DirId, requested_parent: Option<&DirId>, requested_name: Option<&str>) -> Result<String, DatabaseError> {
        self.write(|transaction| move_directory_in(transaction, directory_id, requested_parent, requested_name))
    }

    /// Duplicates a folder and everything under it beneath `destination_parent_id`,
    /// returning the copy's own directory id — what an undo needs to find what
    /// this call created.
    ///
    /// Books are content-addressed, so a copied book is a second placement of
    /// the same asset rather than a second copy of its bytes.
    pub fn copy_directory(&self, directory_id: &DirId, destination_parent_id: &DirId) -> Result<DirId, DatabaseError> {
        self.write(|transaction| copy_directory_in(transaction, directory_id, destination_parent_id, &mut DirId::new_v4))
    }

    /// Puts a book back in a folder it was removed from, reviving the book
    /// itself if that removal was what sent it to Trash. The tombstoned
    /// placement is reused where it still exists, so the book returns under
    /// the file name it had rather than a fresh unique one.
    pub fn restore_book_placement(&self, book_id: &BookId, directory_id: &DirId) -> Result<(), DatabaseError> {
        self.write(|transaction| restore_book_placement_in(transaction, book_id, directory_id))
    }

    /// Copies from an explicit folder, or any live placement for a flat listing.
    /// Returns whether a new destination placement was created, for undo.
    pub fn copy_book_to_directory(&self, book_id: &BookId, source_id: Option<&DirId>, destination_id: &DirId) -> Result<bool, DatabaseError> {
        self.write(|transaction| copy_book_to_directory_in(transaction, book_id, source_id, destination_id))
    }

    /// Atomically move a placement and report whether its destination was new.
    pub fn move_book_placement(&self, book: &BookId, source: &DirId, destination: &DirId) -> Result<bool, DatabaseError> {
        self.write(|tx| {
            let created = live_file_name(tx, destination, book)?.is_none();
            transfer_book_placement_in(tx, book, source, destination, true)?;
            Ok(created)
        })
    }

    pub fn remove_book_placement(&self, book_id: &BookId, source_id: &DirId) -> Result<bool, DatabaseError> {
        self.write(|transaction| remove_book_placement_in(transaction, book_id, source_id))
    }

    pub fn library_trash(&self) -> Result<LibraryTrashView, DatabaseError> {
        let books = query_rows(
            |read| self.connection.library_trash_select(read),
            |row| {
                Ok(TrashedBook {
                    book_id: row.get::<_, BookId>(0)?,
                    title: row.get(1)?,
                    author: row.get(2)?,
                    format: row.get::<_, Option<i64>>(3)?.and_then(BookFormat::from_code).map(|format| format.canonical_extension().to_owned()).unwrap_or_default(),
                    deleted_at: row.get(4)?,
                })
            },
        )?;
        let raw = query_rows(|read| self.connection.library_trash_select_2(read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, Option<String>>(3)?)))?;
        let mut folders = Vec::new();
        for (id, name, deleted_at, parent_name) in raw {
            folders.push(TrashedFolder { id: parse_dir_id(&id)?, name, parent_name, deleted_at });
        }
        Ok(LibraryTrashView { books, folders })
    }

    pub fn trash_book(&self, book_id: &BookId) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            let live: bool = transaction.directory_live_book_exists(&(&book_id), |row| row.get(0))?;
            if !live {
                return Err(DatabaseError::from("book does not exist or is already in Trash"));
            }
            record_book_lifecycle(transaction, book_id, library_replica::BookLifecycleState::Deleted { origin_folder_id: None })?;
            Ok(())
        })
    }

    /// Restore a trashed book using only the database's directory liveness.
    pub fn restore_book(&self, book_id: &BookId) -> Result<(), DatabaseError> {
        let choices = self
            .restore_book_plan(book_id)?
            .into_iter()
            .map(|candidate| {
                let target = candidate.ancestry.iter().find(|ancestor| ancestor.live).map(|ancestor| ancestor.id).unwrap_or(library_model::ROOT_DIR_ID);
                (candidate.original, target)
            })
            .collect::<Vec<_>>();
        self.restore_book_commit(book_id, &choices)
    }

    pub(crate) fn restore_book_plan(&self, book_id: &BookId) -> Result<Vec<RestorePlacement>, DatabaseError> {
        if !book_is_trashed(&self.connection, book_id)? {
            return Err(DatabaseError::from("book is not in Trash"));
        }
        let recoverable = restore_placement_candidates(&self.connection, book_id)?;
        if recoverable.is_empty() {
            return Err(DatabaseError::from("book has no recoverable placement"));
        }
        let mut plan = Vec::with_capacity(recoverable.len());
        for (original, name) in recoverable {
            let mut ancestry = Vec::new();
            let original = parse_dir_id(&original)?;
            let mut target = original;
            let mut visited = HashSet::new();
            while target != library_model::ROOT_DIR_ID {
                if !visited.insert(target) {
                    break;
                }
                let directory: Option<(String, bool)> = query_last(|read| self.connection.restore_book_record_with_parent_select_4(&target.to_string(), read), |row| Ok((row.get(0)?, row.get(1)?)))?;
                let Some((parent, live)) = directory else {
                    break;
                };
                ancestry.push(RestoreAncestor { id: target, live });
                target = parse_dir_id(&parent)?;
            }
            plan.push(RestorePlacement { original, file_name: name, ancestry });
        }
        Ok(plan)
    }

    pub(crate) fn restore_book_commit(&self, book_id: &BookId, choices: &[(DirId, DirId)]) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            if !book_is_trashed(transaction, book_id)? {
                return Err(DatabaseError::from("book is not in Trash"));
            }
            let recoverable: HashMap<DirId, String> = restore_placement_candidates(transaction, book_id)?.into_iter().map(|(original, name)| parse_dir_id(&original).map(|original| (original, name))).collect::<Result<_, _>>()?;
            if recoverable.is_empty() {
                return Err(DatabaseError::from("book has no recoverable placement"));
            }
            let mut originals = HashSet::new();
            if choices.len() != recoverable.len() || choices.iter().any(|(original, _)| !recoverable.contains_key(original) || !originals.insert(*original)) {
                return Err(DatabaseError::from("restore targets do not cover the recoverable placements"));
            }
            // Choosing another folder is an explicit move, not a side effect of
            // trashing. Retain originals that are also selected destinations.
            let targets = choices.iter().map(|(_, target)| *target).collect::<HashSet<_>>();
            for (original, _) in choices {
                if !targets.contains(original) {
                    remove_placement(transaction, original, book_id, None)?;
                }
            }
            record_book_lifecycle(transaction, book_id, library_replica::BookLifecycleState::Present)?;
            transaction.project()?;
            for (original, target) in choices {
                if *target != library_model::ROOT_DIR_ID
                    && !{
                        let directory: Option<(String, bool)> = query_last(|read| transaction.restore_book_record_with_parent_select_4(&target.to_string(), read), |row| Ok((row.get(0)?, row.get(1)?)))?;
                        directory.is_some_and(|(_, live)| live)
                    }
                {
                    return Err(DatabaseError::from("restore target changed; retry the restore"));
                }
                let name = &recoverable[original];
                let existing = live_file_name(transaction, target, book_id)?;
                if existing.is_none() {
                    let occupied = occupied_file_names_in(transaction, &target.to_string())?;
                    let chosen = unique_file_name(name, occupied.iter().map(String::as_str));
                    place_book(transaction, target, book_id, &chosen)?;
                    transaction.project()?;
                }
            }
            Ok(())
        })
    }

    /// Permanently removes a book in Trash. Sync intent and retryable file
    /// cleanup survive independently of the deleted database row.
    pub fn purge_book(&self, book_id: &BookId) -> Result<(), DatabaseError> {
        self.write(|transaction| purge_book_in(transaction, book_id))
    }

    pub fn trash_directory(&self, directory_id: &DirId) -> Result<(), DatabaseError> {
        self.write(|transaction| trash_directory_in(transaction, directory_id))
    }

    pub fn restore_directory(&self, directory_id: &DirId, requested_parent: Option<&DirId>) -> Result<String, DatabaseError> {
        self.write(|transaction| {
            let state = canonical_directory(transaction, directory_id)?;
            if state.lifecycle != Some(DirectoryLifecycleState::Deleted) {
                return Err(DatabaseError::from("folder is not in Trash"));
            }
            let (Some(stored_parent), Some(name)) = (state.parent, state.name) else {
                return Err(DatabaseError::from("folder state is incomplete; retry after sync"));
            };
            let requested_parent = requested_parent.copied().unwrap_or(stored_parent);
            let parent = if directory_exists_in(transaction, &requested_parent.to_string())? { requested_parent } else { library_model::ROOT_DIR_ID };
            let occupied = query_rows(|read| transaction.placements_sibling_folder_names(&parent.to_string(), &directory_id.to_string(), read), |row| row.get::<_, String>(0))?;
            let chosen = unique_folder_name(&name, occupied.iter().map(String::as_str));
            upsert_dir(transaction, directory_id, &parent, &chosen)?;
            let placements = query_rows(|callback| transaction.directory_placements_trashed_from(&(directory_id.to_string()), callback), |row| Ok((row.get::<_, String>(0)?, row.get::<_, BookId>(1)?)))?;
            for (directory, hash) in placements {
                record_local(transaction, LibraryStateEntry::Placement { dir_id: parse_dir_id(&directory)?, book_id: hash, present: true, origin_folder_id: None })?;
            }
            let books = query_rows(|callback| transaction.directory_books_trashed_from(&(directory_id.to_string()), callback), |row| row.get::<_, BookId>(0))?;
            for hash in &books {
                record_book_lifecycle(transaction, hash, library_replica::BookLifecycleState::Present)?;
            }
            // Restore the complete tree and book projections in the database.
            transaction.project()?;
            directory_relative_path(transaction, directory_id)?.ok_or_else(|| DatabaseError::from("restored directory has no path"))?;
            let projected_name = transaction.directory_projected_name(&(directory_id.to_string()), |row| row.get::<_, String>(0))?;
            Ok(projected_name)
        })
    }

    /// Permanently deletes the directory subtree and its placements. Canonical
    /// lifecycle tombstones survive independently for synchronization.
    pub fn purge_directory(&self, directory_id: &DirId) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            if canonical_directory(transaction, directory_id)?.lifecycle != Some(DirectoryLifecycleState::Deleted) {
                return Err(DatabaseError::from("folder is not in Trash"));
            }
            // Hidden descendants are detached in the display tree, so the walk
            // follows retained original parents through suppressed folders.
            let directories = trashed_subtree(transaction, vec![directory_id.to_string()])?;
            if directories.is_empty() {
                return Err(DatabaseError::from("folder is not in Trash"));
            }
            for id in directories {
                record_local(transaction, LibraryStateEntry::DirectoryLifecycle { dir_id: parse_dir_id(&id)?, value: DirectoryLifecycleState::Purged })?;
            }
            Ok(())
        })
    }

    /// Permanently purges every current Trash entry in one transaction.
    /// Folder purging deliberately does not imply book purging, so both
    /// collections are processed explicitly.
    pub fn empty_trash(&self) -> Result<Vec<BookId>, DatabaseError> {
        self.write(|transaction| {
            let roots = query_rows(|read| transaction.empty_trash_roots(read), |row| row.get::<_, String>(0))?;
            let directories = trashed_subtree(transaction, roots)?;
            for id in directories {
                record_local(transaction, LibraryStateEntry::DirectoryLifecycle { dir_id: parse_dir_id(&id)?, value: DirectoryLifecycleState::Purged })?;
            }
            let books = query_rows(|read| transaction.empty_trash_records_select(read), |row| row.get::<_, BookId>(0))?;
            for hash in &books {
                purge_book_in(transaction, hash)?;
            }
            Ok(books)
        })
    }
}

pub(crate) fn restore_book_placement_in(transaction: &WriteTransaction<'_>, book_id: &BookId, directory_id: &DirId) -> Result<(), DatabaseError> {
    if !directory_exists_in(transaction, &directory_id.to_string())? {
        return Err(DatabaseError::from("folder does not exist or is in Trash"));
    }
    let previous = first_column::<Option<String>>(|read| transaction.restore_book_placement_record_select(&directory_id.to_string(), book_id, read))?.flatten();
    let title = first_column::<Option<String>>(|read| transaction.restore_book_placement_record_select_2(book_id, read))?.flatten();
    let requested = previous.or(title).ok_or_else(|| DatabaseError::from("book does not exist"))?;
    let occupied = query_rows(|read| transaction.restore_book_placement_record_select_3(&directory_id.to_string(), book_id, read), |row| row.get::<_, String>(0))?;
    let chosen = unique_file_name(&requested, occupied.iter().map(String::as_str));
    record_book_lifecycle(transaction, book_id, library_replica::BookLifecycleState::Present)?;
    transaction.project()?;
    place_book(transaction, directory_id, book_id, &chosen)?;
    transaction.project()?;
    Ok(())
}

pub(crate) fn move_directory_in(transaction: &WriteTransaction<'_>, directory_id: &DirId, requested_parent: Option<&DirId>, requested_name: Option<&str>) -> Result<String, DatabaseError> {
    if let Some(name) = requested_name {
        validate_library_directory_name(name)?;
    }
    if *directory_id == library_model::ROOT_DIR_ID {
        return Err(DatabaseError::from("the library root cannot be renamed or moved"));
    }
    let existing: Option<(String, String)> = query_last(|read| transaction.live_directory_location(&directory_id.to_string(), read), |row| Ok((row.get(0)?, row.get(1)?)))?;
    let (current_parent, current_name) = existing.ok_or_else(|| DatabaseError::from("folder does not exist or is in Trash"))?;
    let current_parent = parse_dir_id(&current_parent)?;
    let parent_id = requested_parent.copied().unwrap_or(current_parent);
    if !directory_exists_in(transaction, &parent_id.to_string())? {
        return Err(DatabaseError::from("destination folder does not exist"));
    }
    let requested = requested_name.unwrap_or(&current_name);
    let chosen = choose_move_folder_name(transaction, &parent_id.to_string(), &directory_id.to_string(), requested)?;
    let (canonical_parent, canonical_name): (String, String) = transaction.directory_canonical_location(&(directory_id.to_string()), |row| Ok((row.get(0)?, row.get(1)?)))?;
    let parent_changed = requested_parent.is_some() && canonical_parent != parent_id.to_string();
    let name_changed = (requested_name.is_some() || chosen != current_name) && canonical_name != chosen;
    if parent_changed || name_changed || parent_id != current_parent || chosen != current_name {
        let closes_cycle = is_ancestor_or_self(transaction, &directory_id.to_string(), &parent_id.to_string())?;
        if closes_cycle {
            return Err(DatabaseError::from("directory move would create a cycle"));
        }
        // A rename must not adopt a repaired parent; a move must not adopt
        // a numbered display name unless it needs a new name at its destination.
        if parent_changed {
            record_local(transaction, LibraryStateEntry::DirectoryParent { dir_id: *directory_id, parent_id })?;
        }
        if name_changed {
            record_local(transaction, LibraryStateEntry::DirectoryName { dir_id: *directory_id, name: chosen.clone() })?;
        }
    }
    transaction.project()?;
    // Moving can remove a collision suffix while retaining the name intent.
    let projected_name = transaction.directory_projected_name(&(directory_id.to_string()), |row| row.get::<_, String>(0))?;
    Ok(projected_name)
}

pub(crate) fn copy_directory_in(transaction: &WriteTransaction<'_>, directory_id: &DirId, destination_parent_id: &DirId, next_id: &mut impl FnMut() -> DirId) -> Result<DirId, DatabaseError> {
    if *directory_id == library_model::ROOT_DIR_ID {
        return Err(DatabaseError::from("the library root cannot be copied"));
    }
    let name = first_column::<Option<String>>(|read| transaction.copy_directory_record_select(&directory_id.to_string(), read))?.flatten();
    let name = name.ok_or_else(|| DatabaseError::from("folder does not exist or is in Trash"))?;
    if !directory_exists_in(transaction, &destination_parent_id.to_string())? {
        return Err(DatabaseError::from("destination folder does not exist"));
    }
    // The subtree is read as the copy is written, so a destination inside
    // it would be copying a folder into itself; the same query that
    // rejects a cycle-forming move answers this.
    if is_ancestor_or_self(transaction, &directory_id.to_string(), &destination_parent_id.to_string())? {
        return Err(DatabaseError::from("a folder cannot be copied into itself"));
    }
    let occupied = query_rows(|read| transaction.copy_directory_record_select_2(&destination_parent_id.to_string(), read), |row| row.get::<_, String>(0))?;
    let chosen = unique_folder_name(&name, occupied.iter().map(String::as_str));

    let copy_id = next_id();
    let mut pending = vec![(*directory_id, copy_id, chosen, *destination_parent_id)];
    let mut copied_books = Vec::new();
    let mut visited = HashSet::new();
    while let Some((source_id, copy_id, copy_name, copy_parent)) = pending.pop() {
        if !visited.insert(source_id) {
            continue;
        }
        record_directory(transaction, &copy_id, &copy_parent, &copy_name)?;
        // Placements reference their directory immediately, before the batched
        // canonical projection. The copy's fresh IDs and names are already checked.
        stage_directory(transaction, &copy_id, &copy_parent, &copy_name, false)?;
        let placements = query_rows(|read| transaction.copy_directory_record_select_3(&source_id.to_string(), read), |row| Ok((row.get::<_, BookId>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)))?;
        for (hash, file_name, downloaded) in placements {
            // Names are already unique within the source folder and the
            // copy is empty, so each placement keeps the name it had.
            place_book(transaction, &copy_id, &hash, &file_name)?;
            copied_books.push((source_id, copy_id, hash, downloaded));
        }
        let children = query_rows(|read| transaction.copy_directory_record_select_4(&source_id.to_string(), read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        for (child_id, child_name) in children {
            pending.push((parse_dir_id(&child_id)?, next_id(), child_name, copy_id));
        }
    }
    transaction.project()?;
    for (source, destination, hash, downloaded) in copied_books {
        #[cfg(target_arch = "wasm32")]
        if downloaded {
            transaction.shared_set_book_hash_downloaded(&hash, 1)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = downloaded;
        copy_book_baseline(transaction, &source, &destination, &hash)?;
    }
    Ok(copy_id)
}

pub(crate) fn copy_book_to_directory_in(transaction: &WriteTransaction<'_>, book_id: &BookId, source_id: Option<&DirId>, destination_id: &DirId) -> Result<bool, DatabaseError> {
    if !directory_exists_in(transaction, &destination_id.to_string())? {
        return Err(DatabaseError::from("destination folder does not exist"));
    }
    if live_file_name(transaction, destination_id, book_id)?.is_some() {
        return Ok(false);
    }
    let source_id = match source_id {
        Some(source) => *source,
        None => {
            let source = first_column::<String>(|read| transaction.placements_copy_source(book_id, read))?;
            parse_dir_id(source.as_deref().ok_or_else(|| DatabaseError::from("book has no live folder placement"))?)?
        }
    };
    transfer_book_placement_in(transaction, book_id, &source_id, destination_id, false)?;
    Ok(true)
}

pub(crate) fn transfer_book_placement_in(transaction: &WriteTransaction<'_>, book_id: &BookId, source_id: &DirId, destination_id: &DirId, remove_source: bool) -> Result<String, DatabaseError> {
    if source_id == destination_id {
        return Err(DatabaseError::from("source and destination folders are the same"));
    }
    let source: Option<(String, bool)> = query_last(|read| transaction.transfer_book_placement_record_select(&source_id.to_string(), book_id, read), |row| Ok((row.get(0)?, row.get(1)?)))?;
    let (source_name, downloaded): (String, bool) = source.ok_or_else(|| DatabaseError::from("book is not present in the source folder"))?;
    if !directory_exists_in(transaction, &destination_id.to_string())? {
        return Err(DatabaseError::from("destination folder does not exist"));
    }
    let existing = live_file_name(transaction, destination_id, book_id)?;
    let destination_name = if let Some(existing) = existing {
        existing
    } else {
        let chosen = {
            let connection: &rusqlite::Connection = transaction;
            let destination: &str = &destination_id.to_string();
            let requested: &str = &source_name;
            {
                let mut chosen = None;
                for number in 1..=8 {
                    let candidate = if number == 1 { requested.to_owned() } else { library_model::numbered_file_name(requested, number) };
                    let mut occupied = false;
                    connection.placements_file_name_occupied(destination, &portable_name_key(&candidate), |row| {
                        occupied = row.get(0)?;
                        Ok(())
                    })?;
                    if !occupied {
                        chosen = Some(candidate);
                        break;
                    }
                }
                match chosen {
                    Some(name) => name,
                    None => {
                        let names = occupied_file_names_in(connection, destination)?;
                        unique_file_name(requested, names.iter().map(String::as_str))
                    }
                }
            }
        };
        place_book(transaction, destination_id, book_id, &chosen)?;
        transaction.project()?;
        #[cfg(target_arch = "wasm32")]
        if downloaded {
            transaction.shared_set_book_hash_downloaded(&book_id, 1)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = downloaded;
        copy_book_baseline(transaction, source_id, destination_id, book_id)?;
        chosen
    };
    if remove_source {
        remove_placement(transaction, source_id, book_id, None)?;
    }
    Ok(destination_name)
}

pub(crate) fn purge_book_in(transaction: &WriteTransaction<'_>, book_id: &BookId) -> Result<(), DatabaseError> {
    let book_row_id = first_column::<Option<i64>>(|read| transaction.purge_book_record_select(book_id, read))?.flatten();
    let book_row_id = book_row_id.ok_or_else(|| DatabaseError::from("book is not in Trash"))?;

    // Publish placement tombstones before removing their disposable local
    // rows. Other replicas use these before the Purged lifecycle arrives.
    let directories = query_rows(|callback| transaction.directory_live_book_folders(&book_row_id, callback), |row| row.get::<_, String>(0))?;
    for directory in directories {
        remove_placement(transaction, &parse_dir_id(&directory)?, book_id, None)?;
    }
    // Publish the delete intent directly. Projection performs the same physical
    // row deletion for local commands and received lifecycle winners.
    record_book_lifecycle(transaction, book_id, library_replica::BookLifecycleState::Purged)?;
    Ok(())
}

include_sql!("src/placements/sql/schema/tables.sql");
include_sql!("src/placements/sql/schema/index.sql");
include_sql!("src/placements/sql/schema/views.sql");
include_sql!("src/placements/sql/placements.sql");

// ---- scanner ----
// Database-owned contracts for filesystem discovery.
//
// A scanner receives one immutable inventory snapshot and returns observations.
// It never owns a connection, emits application events, or decides when work
// is retried. The library session owns that orchestration.

pub(crate) use book_model::BookFormat;

#[derive(Clone, Debug)]
pub struct ScanSnapshot {
    pub work_revision: i64,
    pub scan_id: i64,
    pub excluded_paths: Vec<String>,
    pub directories: Vec<ScanKnownDirectory>,
    pub books: Vec<ScanKnownBook>,
    pub placements: Vec<ScanPlacement>,
    pub tombstoned_files: Vec<(DirId, String)>,
}

/// Local placement state captured before filesystem I/O, including rows whose
/// fingerprint is unknown (for example, a freshly downloaded book).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanPlacement {
    pub book_id: BookId,
    pub directory: DirId,
    pub name: String,
    pub path: String,
    pub fingerprint: Option<u64>,
    pub downloaded: bool,
    pub projected_path: Option<String>,
}

#[cfg(feature = "scanner")]
fn scan_placements_with_folders(connection: &rusqlite::Connection, folders: &mut FolderPaths<'_>) -> Result<Vec<ScanPlacement>, DatabaseError> {
    scan_placements_since(connection, folders, None, "[]")
}

#[cfg(feature = "scanner")]
fn scan_placements_since(connection: &Connection, folders: &mut FolderPaths<'_>, revision: Option<i64>, directories: &str) -> Result<Vec<ScanPlacement>, DatabaseError> {
    // A placement in a folder that is not live has no path on disk to scan.
    let mut placements = Vec::new();
    try_for_each_row(
        |read| match revision {
            Some(revision) => connection.scanner_changed_placements(revision, directories, read),
            None => connection.scanner_placements(read),
        },
        |row| {
            let book_id = row.get::<_, BookId>(0)?;
            let directory = text_column(row, 1)?;
            let name = text_column(row, 2)?;
            let fingerprint = fingerprint_column(row, 3)?;
            let downloaded = row.get(4)?;
            let projected_path = optional_text_column(row, 5)?;
            let Some(folder) = folders.folder(directory)? else { return Ok(()) };
            placements.push(ScanPlacement {
                book_id,
                directory: parse_dir_id(directory)?,
                path: if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") },
                name: name.to_owned(),
                fingerprint,
                downloaded,
                projected_path: projected_path.map(str::to_owned),
            });
            Ok(())
        },
    )?;
    Ok(placements)
}

/// Refresh journaled books and folders, including both old and new descendants
/// of moved directories. Deleted edges are recovered from the prior snapshot.
#[cfg(feature = "scanner")]
fn scan_inventory_update(connection: &Connection, snapshot: &ScanSnapshot) -> Result<ScanInventoryUpdate, DatabaseError> {
    let mut changed_directories = connection
        .prepare_cached(
            "WITH RECURSIVE affected(id) AS (
        SELECT id FROM local_scan_changed_directory WHERE revision>?1
        UNION SELECT d.id FROM dir d JOIN affected a ON d.parent_id=a.id
    ) SELECT id FROM affected",
        )?
        .query_map([snapshot.work_revision], |row| row.get::<_, String>(0))?
        .map(|id| parse_dir_id(&id?))
        .collect::<Result<HashSet<_>, _>>()?;
    let mut children = HashMap::<DirId, Vec<DirId>>::new();
    if !changed_directories.is_empty() {
        for directory in &snapshot.directories {
            children.entry(directory.parent_id).or_default().push(directory.id);
        }
        let mut pending = changed_directories.iter().copied().collect::<Vec<_>>();
        while let Some(parent) = pending.pop() {
            for child in children.remove(&parent).into_iter().flatten() {
                if changed_directories.insert(child) {
                    pending.push(child);
                }
            }
        }
    }
    let ids = changed_directories.iter().map(ToString::to_string).collect::<Vec<_>>();
    let ids_json = serde_json::to_string(&ids)?;
    let changed = connection
        .prepare_cached(
            "SELECT content_hash FROM local_scan_changed_book INDEXED BY idx_local_scan_changed_revision WHERE revision>?1
        UNION SELECT b.content_hash FROM json_each(?2) affected JOIN book_dir bd ON bd.dir_id=affected.value JOIN book b ON b.row_id=bd.book_row_id",
        )?
        .query_map((snapshot.work_revision, &ids_json), |row| row.get::<_, BookId>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    let mut folders = FolderPaths::for_directories(connection, ids.iter().map(String::as_str))?;
    let placements = scan_placements_since(connection, &mut folders, Some(snapshot.work_revision), &ids_json)?;
    let rows = connection
        .prepare_cached("SELECT d.id,d.parent_id,d.name,d.deleted_at IS NULL FROM json_each(?1) affected JOIN dir d ON d.id=affected.value")?
        .query_map([&ids_json], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, bool>(3)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let directories = rows
        .into_iter()
        .map(|(id, parent, name, live)| Ok(ScanKnownDirectory { id: parse_dir_id(&id)?, parent_id: parse_dir_id(&parent)?, name, deleted: !live, path: if live { folders.folder(&id)?.map(str::to_owned) } else { None } }))
        .collect::<Result<Vec<_>, DatabaseError>>()?;
    Ok(ScanInventoryUpdate { changed, placements, changed_directories, directories })
}

#[cfg(feature = "scanner")]
struct ScanInventoryUpdate {
    changed: HashSet<BookId>,
    placements: Vec<ScanPlacement>,
    changed_directories: HashSet<DirId>,
    directories: Vec<ScanKnownDirectory>,
}

#[cfg(feature = "scanner")]
impl ScanInventoryUpdate {
    fn apply(self, placements: &mut Vec<ScanPlacement>, directories: &mut Vec<ScanKnownDirectory>) {
        if !self.changed.is_empty() || !self.changed_directories.is_empty() {
            placements.retain(|placement| !self.changed.contains(&placement.book_id) && !self.changed_directories.contains(&placement.directory));
            placements.extend(self.placements);
            placements.sort_unstable_by_key(|placement| (placement.directory, placement.book_id));
        }
        if !self.changed_directories.is_empty() {
            directories.retain(|directory| !self.changed_directories.contains(&directory.id));
            directories.extend(self.directories);
            directories.sort_unstable_by_key(|directory| directory.id);
        }
    }
}

#[cfg(feature = "scanner")]
fn scan_pending_paths(connection: &Connection, folders: &mut FolderPaths<'_>) -> Result<Vec<String>, DatabaseError> {
    let mut excluded_paths = Vec::new();
    let pending = serde_json::to_string(&pending_work_directories(connection)?)?;
    let pending_directories = query_rows(|read| connection.scanner_pending_directories(&pending, read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))?;
    for (id, remembered) in pending_directories {
        let live = folders.folder(&id)?;
        excluded_paths.extend(live.into_iter().chain(remembered.as_deref()).map(|path| path.trim_matches('/').to_owned()));
    }
    for operation in crate::native::file_work(connection)? {
        if let Some(snapshot) = crate::native::file_work_snapshot(connection, operation)? {
            excluded_paths.extend(snapshot.book_paths.into_iter().chain([snapshot.resolved_path]).map(|path| path.as_str().trim_matches('/').to_owned()));
        }
    }
    Ok(excluded_paths)
}

#[cfg(feature = "scanner")]
fn scan_directories(connection: &Connection, folders: &mut FolderPaths<'_>) -> Result<Vec<ScanKnownDirectory>, DatabaseError> {
    let directories = query_rows(|read| connection.scanner_known_directories(read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, bool>(3)?)))?;
    let directories = directories
        .into_iter()
        .map(|(id, parent_id, name, live)| Ok(ScanKnownDirectory { path: if live { folders.folder(&id)?.map(str::to_owned) } else { None }, id: DirId::parse_str(&id)?, parent_id: DirId::parse_str(&parent_id)?, name, deleted: !live }))
        .collect::<Result<Vec<_>, DatabaseError>>()?;
    Ok(directories)
}

/// Keep concurrent edits out of this pass without abandoning unrelated files.
#[cfg(feature = "scanner")]
fn changed_scan_paths(connection: &Connection, snapshot: &ScanSnapshot, placements: &[ScanPlacement], directories: &[ScanKnownDirectory], folders: &mut FolderPaths<'_>) -> Result<Vec<String>, DatabaseError> {
    let mut paths = scan_pending_paths(connection, folders)?;
    let old = snapshot.placements.iter().map(|placement| ((placement.directory, placement.book_id), placement)).collect::<HashMap<_, _>>();
    let current = placements.iter().map(|placement| ((placement.directory, placement.book_id), placement)).collect::<HashMap<_, _>>();
    for (before, after) in [(&old, &current), (&current, &old)] {
        for (key, placement) in before {
            if after.get(key) != Some(placement) {
                paths.push(placement.path.clone());
                paths.extend(placement.projected_path.iter().cloned());
            }
        }
    }
    let old = snapshot.directories.iter().map(|directory| (directory.id, directory)).collect::<HashMap<_, _>>();
    let current = directories.iter().map(|directory| (directory.id, directory)).collect::<HashMap<_, _>>();
    for (before, after) in [(&old, &current), (&current, &old)] {
        for (key, directory) in before {
            if after.get(key) != Some(directory) {
                paths.extend(directory.path.iter().cloned());
            }
        }
    }
    // A newly trashed book may no longer have any live placement to compare.
    let tombstoned = query_rows(|read| connection.scanner_tombstoned_files(read), |row| Ok((parse_uuid_column(text_column(row, 0)?, 0)?, row.get::<_, String>(1)?)))?;
    for (directory, name) in tombstoned {
        if !snapshot.tombstoned_files.contains(&(directory, name.clone())) {
            paths.extend(folders.placement(&directory.to_string(), &name)?.map(|path| path.to_string()));
        }
    }
    Ok(paths)
}

#[cfg(feature = "scanner")]
fn scan_path_in(excluded_paths: &[String], path: &str) -> bool {
    let path = Path::new(path.trim_matches('/'));
    excluded_paths.iter().any(|excluded| {
        let excluded = Path::new(excluded.trim_matches('/'));
        path.starts_with(excluded) || excluded.starts_with(path)
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanKnownDirectory {
    pub id: DirId,
    pub parent_id: DirId,
    pub name: String,
    pub path: Option<String>,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct ScanKnownBook {
    pub book_id: BookId,
    pub directory: DirId,
    pub name: String,
    pub fingerprint: u64,
    pub inspection_version: Option<i64>,
    /// Complete playback facts for these verified bytes, including facts
    /// received through sync. This does not claim a local inspection occurred.
    pub cached_audiobook_format: Option<BookFormat>,
    pub cached_pdf: Option<Arc<CachedPdfReader>>,
}

#[derive(Clone, Debug, Default)]
pub struct FilesystemScan {
    pub directories: Vec<CreatedDirectory>,
    pub files: Vec<ScanFileObservation>,
    pub readable: bool,
}

#[derive(Clone, Debug)]
pub struct ScanFileObservation {
    pub directory_entry: bool,
    pub physical_size_bytes: Option<u64>,
    pub directory: DirId,
    pub name: String,
    pub path: String,
    pub fingerprint: u64,
}

#[derive(Clone, Debug, Default)]
pub struct InspectedFilesystemScan {
    pub books: Vec<ImportCommit>,
    pub readable: bool,
}

/// Database-prepared identities and metadata. The scanner persists proofs
/// for these exact identities before returning the batch for admission.
#[cfg(feature = "scanner")]
pub struct PreparedFilesystemScan {
    readable: bool,
    books: Vec<(ImportCommit, BookAddition, ContentHash)>,
}

#[cfg(feature = "scanner")]
impl PreparedFilesystemScan {
    pub fn local_contents(&self) -> Vec<(BookId, ContentHash)> {
        self.books.iter().map(|(import, _, proof)| (import.book_id, *proof)).collect()
    }
}

impl Database {
    /// Presentation and canonical edits; scan bookkeeping and work queues are excluded.
    #[cfg(feature = "scanner")]
    pub fn scan_content_revision(&self) -> Result<i64, DatabaseError> {
        Ok(self
            .connection
            .query_row("SELECT visibility+subjects+authors+metadata+availability+reading+folders+facets+COALESCE((SELECT sequence FROM sync_clock WHERE singleton=1),0) FROM browse_revision WHERE singleton=1", [], |row| row.get(0))?)
    }

    /// Takes the immutable inventory view required by filesystem discovery. The
    /// connection is released before the caller walks or hashes any path.
    /// The scanner supplies its extractor version to select reusable PDF facts.
    #[cfg(feature = "scanner")]
    pub fn scan_snapshot(&self, pdf_inspection_version: i64) -> Result<ScanSnapshot, DatabaseError> {
        self.filesystem_snapshot(pdf_inspection_version, true)
    }

    #[cfg(feature = "scanner")]
    pub fn import_snapshot(&self, pdf_inspection_version: i64) -> Result<ScanSnapshot, DatabaseError> {
        self.filesystem_snapshot(pdf_inspection_version, false)
    }

    #[cfg(feature = "scanner")]
    fn filesystem_snapshot(&self, pdf_inspection_version: i64, scanning: bool) -> Result<ScanSnapshot, DatabaseError> {
        self.write(|transaction| {
            let connection = &*transaction;
            let work_revision = connection.scanner_file_work_revision(|row| row.get(0))?;
            let current = first_column::<i64>(|read| connection.shared_scanner_sequence(read))?.unwrap_or(0);
            let scan_id = current.checked_add(1).ok_or_else(|| DatabaseError::from("scan sequence overflow"))?;
            connection.scanner_set_sequence(scan_id)?;
            let mut folders = FolderPaths::all(connection)?;
            let excluded_paths = scan_pending_paths(connection, &mut folders)?;
            let mut books = Vec::new();
            connection.scanner_known_books(|row| {
                let fingerprint = u64::from_le_bytes(row.get::<_, [u8; 8]>(0)?);
                let book_id = row.get::<_, BookId>(1)?;
                let mut inspection_version = row.get::<_, Option<i64>>(4)?;
                let format = BookFormat::from_code(row.get(5)?);
                let needs_content_hash = format == Some(BookFormat::Mp3Folder) && !connection.query_row("SELECT EXISTS(SELECT 1 FROM local_audiobook_content WHERE book_id=?1)", [book_id], |row| row.get::<_, bool>(0))?;
                if needs_content_hash {
                    inspection_version = None;
                }
                let cached_audiobook_format = if !needs_content_hash && inspection_version.is_none() && matches!(format, Some(BookFormat::M4b | BookFormat::Mp3Folder)) {
                    crate::books::audiobook::reusable_playback_format(book_id, format, row.get(6)?, optional_blob_column(row, 7)?, optional_blob_column(row, 8)?)
                } else {
                    None
                };
                books.push(ScanKnownBook { book_id, directory: parse_uuid_column(text_column(row, 2)?, 2)?, name: row.get(3)?, fingerprint, inspection_version, cached_audiobook_format, cached_pdf: None });
                Ok(())
            })?;
            for book in &mut books {
                if BookFormat::from_file_name(&book.name) == Some(BookFormat::Pdf) && book.inspection_version != Some(pdf_inspection_version) && book.inspection_version.is_none_or(|version| version >= 0) {
                    if let Some(checksum) = self.local_content_hash(book.book_id, book.directory)? {
                        book.cached_pdf = self.cached_pdf_reader(checksum)?.map(Arc::new);
                    }
                }
            }
            let directories = scan_directories(connection, &mut folders)?;
            let tombstoned_files = query_rows(|read| connection.scanner_tombstoned_files(read), |row| Ok((parse_uuid_column(text_column(row, 0)?, 0)?, row.get::<_, String>(1)?)))?;
            // The inventory above already resolved live folders. Reuse those
            // paths instead of walking their ancestry again per folder.
            let placements = scan_placements_with_folders(connection, &mut folders)?;
            ({
                use crate::assets::ActivitySql;

                if scanning {
                    connection.activity_begin_scan()?;
                }
            });
            Ok(ScanSnapshot { work_revision, scan_id, excluded_paths, directories, books, placements, tombstoned_files })
        })
    }

    /// Resolve a complete inspection batch in one database request. Preparing
    /// once keeps durable checksum proofs and admitted book identities aligned.
    #[cfg(feature = "scanner")]
    pub fn prepare_filesystem_scan_batch(&self, known: &[ScanKnownBook], inspected: InspectedFilesystemScan) -> Result<PreparedFilesystemScan, DatabaseError> {
        let preparation = ProfileSpan::new("database_batch_preparation", "batch");
        let prepared_books = inspected
            .books
            .into_iter()
            .map(|mut import| {
                if !import.published.published || import.published.fingerprint.is_none() {
                    return Err(DatabaseError::from("scanned content requires a published file revision"));
                }
                let identity_profile = ProfileSpan::new("database_identity_lookup", &import.published.name);
                let unchanged = known.iter().find(|known| known.directory == import.parent_id && known.name == import.published.name && Some(known.fingerprint) == import.published.fingerprint).map(|known| known.book_id);
                import.book_id = self.resolve_observed_content(import.byte_checksum, import.audiobook_content_hash, import.source_identity, unchanged)?;
                let proof = import.byte_checksum.or(import.audiobook_content_hash).ok_or_else(|| DatabaseError::from("scanned content requires a checksum"))?;
                drop(identity_profile);
                let metadata = ProfileSpan::new("metadata_normalization", &import.published.name);
                let prepared = import.prepare_inspection()?.ok_or_else(|| DatabaseError::from("scanned content requires an inspection"))?;
                drop(metadata);
                Ok((import, prepared, proof))
            })
            .collect::<Result<Vec<_>, DatabaseError>>()?;
        drop(preparation);
        Ok(PreparedFilesystemScan { readable: inspected.readable, books: prepared_books })
    }

    /// Prepare and publish inspected observations through the same admission
    /// boundary used when checksum proofs were prepared separately.
    #[cfg(feature = "scanner")]
    pub fn apply_filesystem_scan_batch(
        &self, snapshot: &mut ScanSnapshot, discovery: &FilesystemScan, inspected: InspectedFilesystemScan, complete: bool, matcher: Option<crate::ContributorNameMatcher>,
    ) -> Result<ScanApplyResult, DatabaseError> {
        let prepared = self.prepare_filesystem_scan_batch(&snapshot.books, inspected)?;
        self.apply_prepared_filesystem_scan_batch(snapshot, discovery, prepared, complete, matcher)
    }

    /// Publish prepared books incrementally. Only the final, readable batch
    /// may reconcile missing files. Concurrent edits exclude affected paths and
    /// request one follow-up scan; unrelated observations still commit.
    #[cfg(feature = "scanner")]
    pub fn apply_prepared_filesystem_scan_batch(
        &self, snapshot: &mut ScanSnapshot, discovery: &FilesystemScan, prepared: PreparedFilesystemScan, complete: bool, matcher: Option<crate::ContributorNameMatcher>,
    ) -> Result<ScanApplyResult, DatabaseError> {
        self.apply_filesystem_observations(snapshot, discovery, prepared, complete, false, matcher).map(|(result, _)| result)
    }

    /// Common admission for discovery and explicit imports. Explicit imports
    /// may restore removed books and never reconcile missing unselected files.
    #[cfg(feature = "scanner")]
    pub fn apply_filesystem_observations(
        &self, snapshot: &mut ScanSnapshot, discovery: &FilesystemScan, prepared: PreparedFilesystemScan, complete: bool, importing: bool, matcher: Option<crate::ContributorNameMatcher>,
    ) -> Result<(ScanApplyResult, Vec<ImportedBook>), DatabaseError> {
        let _call = ProfileSpan::new("scan_database_apply", "batch");
        let readable = discovery.readable && prepared.readable;
        let reconcile_missing = complete && !importing && readable;
        let prepared_books = prepared.books;
        let mut next_guard = None;
        let waiting = ProfileSpan::new("database_writer_wait", "batch");
        let result = self.write(|transaction| {
            drop(waiting);
            let _body = ProfileSpan::new("scan_transaction_body", "batch");
            let guard = ProfileSpan::new("placement_guard", "batch");
            let current_revision: i64 = transaction.scanner_file_work_revision(|row| row.get(0))?;
            let current_sequence = first_column::<i64>(|read| transaction.shared_scanner_sequence(read))?.unwrap_or_default();
            let mut needs_rescan = current_revision != snapshot.work_revision || current_sequence != snapshot.scan_id;
            let mut excluded_paths = snapshot.excluded_paths.clone();
            if needs_rescan {
                let mut placements = snapshot.placements.clone();
                let mut directories = snapshot.directories.clone();
                scan_inventory_update(transaction, snapshot)?.apply(&mut placements, &mut directories);
                let mut folders = FolderPaths::new(transaction);
                excluded_paths.extend(changed_scan_paths(transaction, snapshot, &placements, &directories, &mut folders)?);
                excluded_paths.sort_unstable();
                excluded_paths.dedup();
                log::debug!(target: "library_add_profile", "follow_up_scan=file_work_or_placements expected_revision={} actual_revision={current_revision} excluded_paths={}", snapshot.work_revision, excluded_paths.len());
            }
            drop(guard);
            let directories = ProfileSpan::new("directory_updates", "batch");
            for directory in &discovery.directories {
                if excluded_paths.iter().any(|excluded| Path::new(&directory.relative_path).starts_with(Path::new(excluded))) {
                    continue;
                }
                if canonical_directory(transaction, &directory.id)?.lifecycle.is_some_and(|state| state != DirectoryLifecycleState::Present) {
                    excluded_paths.push(directory.relative_path.clone());
                    needs_rescan = true;
                    continue;
                }
                // A retained physical path can be a local collision alias after
                // relocation. Observing it again must not rewrite synced intent.
                let retained: bool = transaction.scanner_directory_projection_retained(&directory.id.to_string(), &directory.parent_id.to_string(), &directory.relative_path, |row| row.get(0))?;
                if !retained {
                    record_directory(transaction, &directory.id, &directory.parent_id, &directory.name)?;
                    // Keep earlier edges visible to subsequent cycle checks.
                    // Hidden staging rows permit concurrent name collisions;
                    // the final batched projection chooses their display names.
                    use crate::sync::SyncApplySql;
                    if directory.parent_id != ROOT_DIR_ID {
                        transaction.ensure_remote_directory_placeholder(&directory.parent_id.to_string())?;
                    }
                    stage_directory(transaction, &directory.id, &directory.parent_id, &directory.name, true)?;
                }
            }
            transaction.project()?;
            drop(directories);
            let mut admitted = Vec::new();
            let mut context = ImportContext::default();
            let mut catalog_records = Vec::new();
            let mut refreshed = HashSet::new();
            let mut pending = Vec::with_capacity(prepared_books.len());
            let mut pending_books = HashSet::new();
            let mut pending_names = HashSet::new();
            let flush = |pending: &mut Vec<(ImportCommit, BookId, Option<ContentHash>)>, context: &mut ImportContext| -> Result<(), DatabaseError> {
                if pending.is_empty() {
                    return Ok(());
                }
                // File observations require live placement rows. Project the
                // admitted metadata together before recording those observations.
                transaction.project_with_contributors(&mut context.contributors)?;
                for (observation, book_id, checksum) in pending.drain(..) {
                    observation.record(transaction)?;
                    if checksum.is_some() && crate::content_identity::expected_hash(transaction, book_id)?.is_none() {
                        transaction.execute("UPDATE book_transfer SET upload_checksum=?2 WHERE content_hash=?1 AND upload_id IS NOT NULL", rusqlite::params![book_id, checksum])?;
                    }
                }
                Ok(())
            };
            'books: for (import, prepared, _) in prepared_books {
                let checksum = import.byte_checksum;
                let _book = ProfileSpan::new("book_import", &import.published.name);
                if scan_path_in(&excluded_paths, &import.published.relative_path) {
                    continue;
                }
                if !context.directory_is_live(transaction, &import.parent_id)? {
                    needs_rescan = true;
                    continue;
                }
                if let Some((body, _)) = canonical_body(transaction, "book_lifecycle", &StateKey::Book(import.book_id), "")? {
                    let state: LibraryStateEntry = storage::decode(&body)?;
                    if !importing && matches!(state, LibraryStateEntry::BookLifecycle { value, .. } if value != library_replica::BookLifecycleState::Present) {
                        needs_rescan = true;
                        continue;
                    }
                }
                // Scanned books commit through the same identity-resolution and
                // placement logic explicit import uses, so a scan-discovered book
                // gets its title, authors, and subjects just like an imported one.
                let book_id = import.book_id;
                if reconcile_missing {
                    refreshed.insert((import.parent_id, book_id));
                }
                let name = (import.parent_id, portable_name_key(&import.published.name));
                // Repeated identities need their original projected facts;
                // repeated destination names need live collision checks.
                if pending_books.contains(&book_id) || pending_names.contains(&name) {
                    flush(&mut pending, &mut context)?;
                    pending_books.clear();
                    pending_names.clear();
                }
                // Observed bytes may replace an old identity at this exact path.
                // Staged imports check collisions before publishing their bytes.
                for old in snapshot.placements.iter().filter(|old| old.directory == import.parent_id && old.name == import.published.name && old.book_id != book_id) {
                    if scan_path_in(&excluded_paths, &old.path) {
                        continue 'books;
                    }
                    // Finish observations before removing a placement that an
                    // earlier book in this batch may still refer to.
                    flush(&mut pending, &mut context)?;
                    pending_books.clear();
                    pending_names.clear();
                    remove_placement(transaction, &old.directory, &old.book_id, None)?;
                    transaction.directory_clear_placement_hash(&(old.directory.to_string()), &(&old.book_id))?;
                    transaction.project()?;
                    forget_file(transaction, &old.directory.to_string(), &old.book_id)?;
                }
                let admission = ProfileSpan::new("book_admission", "book");
                if importing {
                    if let Some(record) = import.byte_checksum.map(|checksum| crate::catalog::import_record(checksum, import.format)).transpose()?.flatten() {
                        catalog_records.push((book_id, record));
                    }
                }
                let created = importing && self.transfer_destination_name(&book_id, &import.parent_id)?.is_none();
                let (_, observation) = admit_import(transaction, import, Some(prepared), matcher, None, Some(&mut context))?;
                admitted.push(ImportedBook { book_id, created });
                drop(admission);
                pending.push((observation, book_id, checksum));
                pending_books.insert(book_id);
                pending_names.insert(name);
            }
            flush(&mut pending, &mut context)?;
            for (book, record) in catalog_records {
                crate::enrichment::facts::record_catalog_answer(transaction, &book, record)?;
            }
            let finalization = ProfileSpan::new("scan_reconciliation", "batch");
            if complete {
                let known: HashMap<_, _> = snapshot.placements.iter().map(|old| ((old.directory, old.name.as_str()), old)).collect();
                {
                    let mut sizes = transaction.prepare_cached(
                        "UPDATE local_file_projection SET physical_size_bytes=?3
                         WHERE content_hash=?1 AND dir_id=?2 AND relative_path='/'||ltrim(?4,'/') AND physical_size_bytes IS NOT ?3
                         AND EXISTS(SELECT 1 FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE b.content_hash=?1 AND bd.dir_id=?2 AND bd.local_hash=?5)",
                    )?;
                    for file in &discovery.files {
                        if scan_path_in(&excluded_paths, &file.path) {
                            continue;
                        }
                        let Some(old) = known.get(&(file.directory, file.name.as_str())).filter(|old| old.fingerprint == Some(file.fingerprint)) else { continue };
                        if !old.downloaded || old.projected_path.as_deref().map(|path| path.trim_matches('/')) != Some(file.path.trim_matches('/')) {
                            let publication = PublishedStagedBook { physical_size_bytes: file.physical_size_bytes, name: file.name.clone(), relative_path: file.path.clone(), published: true, fingerprint: old.fingerprint };
                            crate::native::observations::record_file(transaction, &file.directory.to_string(), &old.book_id, &publication, crate::native::observations::Revision::Retained)?;
                        } else if let Some(size) = file.physical_size_bytes {
                            sizes.execute(rusqlite::params![old.book_id, file.directory.to_string(), i64::try_from(size)?, file.path, file.fingerprint.to_le_bytes()])?;
                        }
                    }
                }
                if reconcile_missing && !needs_rescan {
                    let observed = discovery.files.iter().map(|file| (file.directory, file.name.as_str())).collect::<HashSet<_>>();
                    let observed_paths = discovery.files.iter().map(|file| file.path.trim_matches('/')).collect::<HashSet<_>>();
                    for old in &snapshot.placements {
                        if !old.downloaded && old.projected_path.is_none() && old.fingerprint.is_none() {
                            continue;
                        }
                        if observed.contains(&(old.directory, old.name.as_str()))
                            || refreshed.contains(&(old.directory, old.book_id))
                            || scan_path_in(&excluded_paths, &old.path)
                            || old.projected_path.as_deref().is_some_and(|path| scan_path_in(&excluded_paths, path) || observed_paths.contains(path.trim_matches('/')))
                        {
                            continue;
                        }
                        // Absence is local availability, not a synchronized deletion.
                        forget_file(transaction, &old.directory.to_string(), &old.book_id)?;
                    }
                }
            }
            drop(finalization);
            if complete {
                ({
                    use crate::assets::ActivitySql;
                    let connection: &rusqlite::Connection = transaction;

                    connection.activity_finish_scan(if readable { "idle" } else { "failed" })?;
                });
            }
            // Include our own writes in the next guard, retaining exclusions for
            // concurrent edits until the follow-up walk sees their final paths.
            transaction.project()?;
            #[cfg(not(target_arch = "wasm32"))]
            for directory in &discovery.directories {
                if excluded_paths.iter().any(|excluded| Path::new(&directory.relative_path).starts_with(Path::new(excluded))) {
                    continue;
                }
                if directory_relative_path(transaction, &directory.id)?.as_deref() == Some(directory.relative_path.trim_matches('/')) {
                    use crate::native::NativeFileWorkSql;
                    transaction.native_set_directory_projection(&directory.id.to_string(), &directory.relative_path)?;
                }
            }
            let _refresh = ProfileSpan::new("scan_guard_refresh", "batch");
            let inventory = scan_inventory_update(transaction, snapshot)?;
            next_guard = Some((transaction.scanner_file_work_revision(|row| row.get(0))?, inventory, excluded_paths));
            Ok((if needs_rescan { ScanApplyResult::AppliedNeedsRescan } else { ScanApplyResult::Applied }, admitted))
        })?;
        if let Some((revision, inventory, excluded_paths)) = next_guard {
            // Merge the in-memory inventory after releasing the database writer.
            inventory.apply(&mut snapshot.placements, &mut snapshot.directories);
            snapshot.work_revision = revision;
            snapshot.excluded_paths = excluded_paths;
        }
        Ok(result)
    }
}

// Only filesystem scanning reads and writes through these queries.
#[cfg(feature = "scanner")]
include_sql!("src/placements/sql/scanner.sql");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanApplyResult {
    Applied,
    /// Unaffected observations committed; concurrent edits need a later walk.
    AppliedNeedsRescan,
}

// ---- paths ----
// Read-only book metadata used to resolve physical storage.
//
// The filesystem layer receives the resulting values; it never opens the
// library database to discover them.

/// Database facts required to open a locally materialized book.
/// Filesystem code receives only `path`; it never consults SQLite itself.
pub struct LocalBookInfo {
    pub format: book_model::BookFormat,
    pub path: Option<RelativeBookPath>,
}

impl Database {
    pub fn pdf_metadata(&self, hash: &BookId) -> Result<Option<PdfReaderMetadata>, DatabaseError> {
        let bytes = first_column::<Vec<u8>>(|read| self.connection.stored_pdf_metadata(hash, read))?;
        Ok(bytes.and_then(|bytes| crate::stored_document::decode::<PdfReaderMetadata>(&bytes).ok()).filter(|metadata| metadata.valid_for(&hash)))
    }

    pub fn local_book_info(&self, hash: &BookId) -> Result<LocalBookInfo, DatabaseError> {
        let connection = &self.connection;
        let format = first_column::<Option<i64>>(|read| connection.shared_book_format(hash, read))?;
        let format = format.flatten().and_then(BookFormat::from_code).ok_or_else(|| DatabaseError::from("book format missing"))?;
        let placements = query_rows(|read| connection.readable_placements(hash, read), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)))?;
        // Prefer a placement with local bytes, so the reader opens bytes that
        // are present instead of failing on an arbitrarily chosen empty one.
        let mut folders = FolderPaths::new(connection);
        let mut candidates = Vec::new();
        for (dir_id, file_name, downloaded) in placements {
            #[cfg(not(target_arch = "wasm32"))]
            if downloaded {
                let projected = connection.query_row("SELECT relative_path FROM local_file_projection WHERE content_hash=?1 AND dir_id=?2", (hash, &dir_id), |row| row.get::<_, String>(0)).optional()?;
                if let Some(path) = projected {
                    candidates.push((true, stored_book_path(&path)?));
                    continue;
                }
            }
            if let Some(path) = folders.placement(&dir_id, &file_name)? {
                candidates.push((downloaded, path));
            }
        }
        let path = candidates.into_iter().min_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1))).map(|(_, path)| path);
        Ok(LocalBookInfo { format, path })
    }

    /// Every remembered native path for a book, including a source
    /// retained while a move is pending.
    pub fn book_paths(&self, hash: &BookId) -> Result<Vec<RelativeBookPath>, DatabaseError> {
        book_paths_in(&self.connection, hash)
    }

    /// Directory identities whose physical markers belong to this library,
    /// including retained and trashed folders.
    pub fn registered_library_directory_ids(&self) -> Result<HashSet<DirId>, DatabaseError> {
        Ok(self.connection.prepare_cached("SELECT id FROM dir")?.query_map([], |row| row.get::<_, String>(0))?.map(|row| parse_dir_id(&row?)).collect::<Result<_, _>>()?)
    }

    /// Registered physical files, including retained and trashed placements.
    /// A root move must never infer ownership from a directory listing.
    pub fn registered_library_files(&self) -> Result<Vec<(BookId, RelativeBookPath)>, DatabaseError> {
        let connection = &self.connection;
        let snapshot = connection.is_autocommit().then(|| connection.unchecked_transaction()).transpose()?;
        let mut files = query_rows(|read| connection.registered_file_projection_paths(read), |row| Ok((row.get::<_, BookId>(0)?, stored_book_path_column(row, 1)?)))?;
        let mut folders = FolderPaths::all(connection)?;
        try_for_each_row(
            |read| connection.registered_file_placements(read),
            |row| {
                if let Some(path) = folders.placement(text_column(row, 1)?, text_column(row, 2)?)? {
                    files.push((row.get(0)?, path));
                }
                Ok(())
            },
        )?;
        if let Some(snapshot) = snapshot {
            snapshot.commit()?;
        }
        Ok(files)
    }

    /// Sum observed physical files, counting a physical path once. Unknown
    /// sizes are filled by the next normal scan rather than a settings walk.
    pub fn local_book_storage_bytes(&self) -> Result<Option<u64>, DatabaseError> {
        let (missing, total): (i64, i64) = self.connection.query_row(
            "SELECT COALESCE(SUM(bytes IS NULL),0),COALESCE(SUM(bytes),0) FROM (
                SELECT p.relative_path,MAX(p.physical_size_bytes) AS bytes
                FROM local_file_projection p JOIN book b ON b.content_hash=p.content_hash
                WHERE b.deleted_at IS NULL GROUP BY p.relative_path
            )",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((missing == 0).then_some(total as u64))
    }

    /// Load cached PDF metadata for the selected placement without checking the file.
    pub fn local_pdf_metadata(&self, hash: &BookId, relative_path: &str) -> Result<Option<PdfReaderMetadata>, DatabaseError> {
        let Some((current, directory, _)) = book_at_path(&self.connection, relative_path)? else { return Ok(None) };
        if current != *hash {
            return Ok(None);
        }
        if let Some(local) = self.local_content_hash(*hash, directory)? {
            if let Some(canonical) = self.canonical_content_hash(*hash)? {
                if local != canonical {
                    return Ok(None);
                }
            } else {
                // Before the first upload, an edited file may have outgrown
                // its immutable import metadata. Let the reader inspect it.
                let revisions: i64 = self.connection.query_row("SELECT count(*) FROM local_content_alias WHERE book_id=?1", [hash], |row| row.get(0))?;
                if revisions > 1 {
                    return Ok(None);
                }
            }
        }
        self.pdf_metadata(hash)
    }

    /// Live file names already occupied in a destination folder. Physical
    /// name collisions are checked separately by the file store.
    pub fn shared_occupied_file_names(&self, destination: &DirId) -> Result<Vec<String>, DatabaseError> {
        occupied_file_names_in(&self.connection, &destination.to_string())
    }
}

include_sql!("src/placements/sql/book_paths.sql");

fn record_book_lifecycle(connection: &WriteTransaction<'_>, hash: &BookId, value: library_replica::BookLifecycleState) -> Result<(), DatabaseError> {
    record_local(connection, LibraryStateEntry::BookLifecycle { book_id: *hash, value })
}

fn remove_placement(connection: &WriteTransaction<'_>, directory: &DirId, hash: &BookId, origin_folder_id: Option<String>) -> Result<(), DatabaseError> {
    connection.directory_clear_placement_download(&(directory.to_string()), &(&hash))?;
    record_local(connection, LibraryStateEntry::Placement { dir_id: *directory, book_id: *hash, present: false, origin_folder_id })
}

include_sqlite_sql::include_sql!("src/placements/sql/directory_operations.sql");

/// WriteTransaction-scoped source removal shared with cross-library moves.
pub(crate) fn remove_book_placement_in(transaction: &WriteTransaction<'_>, book_id: &BookId, source_id: &DirId) -> Result<bool, DatabaseError> {
    if !transaction.remove_book_placement_record_select(&source_id.to_string(), book_id, |row| row.get::<_, bool>(0))? {
        return Err(DatabaseError::from("book is not present in this folder"));
    }
    let orphaned = transaction.remove_book_placement_record_select_2(book_id, &source_id.to_string(), |row| row.get(0))?;
    if orphaned {
        // Removing the last copy trashes the book, retaining its placement
        // so restore does not have to reconstruct membership from clocks.
        record_book_lifecycle(transaction, book_id, library_replica::BookLifecycleState::Deleted { origin_folder_id: Some(source_id.to_string()) })?;
    } else {
        remove_placement(transaction, source_id, book_id, None)?;
    }
    Ok(orphaned)
}

/// WriteTransaction-scoped source removal shared with cross-library moves.
pub(crate) fn trash_directory_in(transaction: &WriteTransaction<'_>, directory_id: &DirId) -> Result<(), DatabaseError> {
    if *directory_id == library_model::ROOT_DIR_ID {
        return Err(DatabaseError::from("the library root cannot be moved to Trash"));
    }
    if !directory_exists_in(transaction, &directory_id.to_string())? {
        return Err(DatabaseError::from("folder does not exist or is already in Trash"));
    }
    let subtree = serde_json::to_string(&walk_down(transaction, vec![directory_id.to_string()], false)?)?;
    let hashes = query_rows(|read| transaction.trash_subtree_only_books(&subtree, read), |row| row.get::<_, BookId>(0))?;
    for hash in hashes {
        record_book_lifecycle(transaction, &hash, library_replica::BookLifecycleState::Deleted { origin_folder_id: Some(directory_id.to_string()) })?;
    }
    // Only books still present elsewhere need independent placement removals.
    transaction.project()?;
    let removed = query_rows(|callback| transaction.directory_live_subtree_placements(&(&subtree), callback), |row| Ok((row.get::<_, String>(0)?, row.get::<_, BookId>(1)?)))?;
    for (directory, hash) in removed {
        remove_placement(transaction, &parse_dir_id(&directory)?, &hash, Some(directory_id.to_string()))?;
    }
    record_local(transaction, LibraryStateEntry::DirectoryLifecycle { dir_id: *directory_id, value: DirectoryLifecycleState::Deleted })?;
    Ok(())
}

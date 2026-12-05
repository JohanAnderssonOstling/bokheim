//! Native (on-device) filesystem state: work, directories, staged books.

use crate::placements::DirectoryOperationsSql;
use crate::placements::{directory_relative_path, live_book_placements_in, stored_book_path_column, stored_placement_path};
use crate::query_methods::{parse_uuid_column, query_last, query_rows, text_column};
use NativeFileChange::{Materialize, Remove};
use content_address::ContentHash;
use library_model::portable_name_key;
use library_model::{PublishedStagedBook, RelativeBookPath};
use rusqlite::{Connection, Row};
pub(crate) mod observations;
mod relocation;

pub(crate) use crate::shared_sql::SharedSql;
pub(crate) use rusqlite::OptionalExtension;
// ---- native ----
// Native staged-book snapshots and conditional projection commits.

pub(crate) use crate::{Database, DatabaseError};
pub(crate) use content_address::BookId;
pub(crate) use include_sqlite_sql::include_sql;
pub(crate) use library_model::DirId;

#[derive(Clone, Debug)]
pub struct NativeBookSnapshot {
    pub book_id: BookId,
    pub directory: DirId,
    pub name: String,
    pub relative_path: RelativeBookPath,
    pub occupied_names: Vec<String>,
    pub format: book_model::BookFormat,
    pub audiobook_track_titles: Vec<(String, String)>,
}

impl Database {
    /// A replacement content folder has no verified local bytes. Keep canonical
    /// membership, reading state, and remote presence; clear physical observations
    /// so repair never materializes missing books.
    pub fn reset_local_storage(&self) -> Result<Vec<BookId>, DatabaseError> {
        self.write(|tx| {
            let affected = tx
                .prepare(
                    "SELECT content_hash FROM book WHERE row_id IN (
                    SELECT book_row_id FROM library_book_presence WHERE downloaded
                 )",
                )?
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<BookId>, _>>()?;
            tx.execute_batch(
                "UPDATE book_dir SET is_downloaded=0,local_hash=NULL,size_bytes=NULL;
                 DELETE FROM local_file_projection;
                 DELETE FROM local_directory_projection;
                 UPDATE book_transfer SET upload_id=NULL,upload_size=NULL,
                     cover_state=NULL,cover_checked=0;",
            )?;
            Ok(affected)
        })
    }

    pub fn complete_downloaded_book_with_content(&self, snapshot: NativeBookSnapshot, publication: PublishedStagedBook, size_bytes: u64, checksum: ContentHash, thumbnail_set_exists: bool) -> Result<(), DatabaseError> {
        self.write(|connection| {
            let current = crate::placements::book_at_path(connection, snapshot.relative_path.as_str())?;
            let directory = snapshot.directory;
            let placement_current = current.is_some_and(|(hash, dir, name)| hash == snapshot.book_id && dir == directory && name == snapshot.name);
            let conflict = placement_current && connection.shared_book_name_conflict(&directory.to_string(), &portable_name_key(&publication.name), &snapshot.book_id, |row| row.get::<_, bool>(0))?;
            if !placement_current || conflict {
                if publication.published {
                    // These verified bytes still exist even if their logical placement disappeared.
                    connection.shared_scanner_publish_projection(&snapshot.book_id, &directory.to_string(), &publication.relative_path, publication.physical_size_bytes.map(i64::try_from).transpose()?)?;
                }
                return Ok(());
            }
            connection.native_rename_book(&directory.to_string(), &snapshot.book_id, &publication.name)?;
            if publication.published && publication.fingerprint.is_none() {
                return Err(DatabaseError::from("published native file has no fingerprint"));
            }
            observations::record_file(connection, &directory.to_string(), &snapshot.book_id, &publication, observations::Revision::Remote { size: i64::try_from(size_bytes)? })?;

            connection.native_record_remote_book(&snapshot.book_id)?;

            if !thumbnail_set_exists {
                connection.native_request_thumbnail(&snapshot.book_id)?;
            }
            crate::content_identity::freeze_content(connection, snapshot.book_id, checksum, Some(size_bytes))?;
            crate::content_identity::observe_content(connection, snapshot.book_id, snapshot.directory, checksum)?;
            Ok(())
        })
    }
}

include_sql!("src/native/sql/schema/tables.sql");
include_sql!("src/native/sql/schema/index.sql");
include_sql!("src/native/sql/native_file_work.sql");

// ---- work ----
// Operation-local plans and conditional commits of physical facts.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeFileWork {
    pub book_id: BookId,
    pub change: NativeFileChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeFileChange {
    Materialize(DirId),
    Remove(RelativeBookPath),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeFileWorkSnapshot {
    pub work: NativeFileWork,
    pub resolved_path: RelativeBookPath,
    pub previous_path: Option<RelativeBookPath>,
    pub book_paths: Vec<RelativeBookPath>,
    pub live_book_paths: Vec<RelativeBookPath>,
    pub movable_book_paths: Vec<RelativeBookPath>,
    pub staged_source: bool,
    pub canonical_hash: Option<ContentHash>,
}

impl Database {
    /// Plans contain only current facts and live for the owning operation.
    pub fn native_file_work(&self, books: Option<&[BookId]>) -> Result<Vec<NativeFileWork>, DatabaseError> {
        match books {
            None => file_work(&self.connection),
            Some(books) => books.iter().map(|book| book_file_work(&self.connection, book)).collect::<Result<Vec<_>, _>>().map(|plans| plans.into_iter().flatten().collect()),
        }
    }

    /// Capture descendants and retained Trash sources before a local tree edit.
    pub fn file_change_scope(&self, mut books: Vec<BookId>, directories: Vec<DirId>) -> Result<(Vec<BookId>, Vec<DirId>), DatabaseError> {
        if directories.is_empty() {
            books.sort_unstable();
            books.dedup();
            return Ok((books, directories));
        }
        let roots = serde_json::to_string(&directories)?;
        let directories = self
            .connection
            .prepare_cached(
                "WITH RECURSIVE scope(id) AS (
                SELECT value FROM json_each(?1)
                UNION SELECT d.id FROM dir d JOIN scope s ON d.parent_id=s.id OR d.canonical_parent_id=s.id WHERE d.id!=s.id
            ) SELECT id FROM scope ORDER BY id",
            )?
            .query_map([roots], |row| directory_id_column(row, 0))?
            .collect::<Result<Vec<_>, _>>()?;
        let requested = serde_json::to_string(&directories)?;
        books.extend(
            self.connection
                .prepare_cached(
                    "SELECT b.content_hash FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id
                WHERE bd.dir_id IN (SELECT value FROM json_each(?1)) OR bd.trash_origin_dir_id IN (SELECT value FROM json_each(?1))
             UNION SELECT content_hash FROM book WHERE trash_origin_dir_id IN (SELECT value FROM json_each(?1))
             UNION SELECT content_hash FROM local_file_projection WHERE dir_id IN (SELECT value FROM json_each(?1))",
                )?
                .query_map([requested], |row| row.get::<_, BookId>(0))?
                .collect::<Result<Vec<_>, _>>()?,
        );
        books.sort_unstable();
        books.dedup();
        Ok((books, directories))
    }

    pub fn retired_books(&self, books: &[BookId]) -> Result<Vec<BookId>, DatabaseError> {
        let books = serde_json::to_string(books)?;
        Ok(query_rows(|read| self.connection.native_retired_books(&books, read), |row| row.get(0))?)
    }

    pub fn native_file_work_snapshot(&self, work: NativeFileWork) -> Result<Option<NativeFileWorkSnapshot>, DatabaseError> {
        file_work_snapshot(&self.connection, work)
    }

    pub fn complete_native_file_change(&self, snapshot: NativeFileWorkSnapshot, publication: PublishedStagedBook, thumbnail_set_exists: bool, publish: impl FnOnce() -> Result<(), DatabaseError>) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            let Some(current) = self.native_file_work_snapshot(snapshot.work.clone())? else { return Ok(()) };
            let work = &current.work;
            let hash = &work.book_id;
            if current != snapshot {
                return Err(DatabaseError::from("file placement changed during reconciliation; retry"));
            }
            if publication.published {
                match &work.change {
                    Remove(_) => {
                        if current.staged_source || current.live_book_paths.contains(&current.resolved_path) {
                            return Err(DatabaseError::from("placement became live before removal; retry"));
                        }
                        publish()?;
                        // Do not forget a replacement file now recorded for the same membership.
                        if let Some(dir) = transaction.observations_file_directory(hash, &publication.relative_path, |row| row.get::<_, String>(0)).optional()? {
                            observations::forget_file(transaction, &dir, hash)?;
                        }
                    }
                    Materialize(directory) => {
                        let dir_id = directory.to_string();
                        let name = &publication.name;
                        if transaction.shared_book_name_conflict(&dir_id, &portable_name_key(name), hash, |row| row.get(0))? {
                            return Err(DatabaseError::from("destination filename is occupied; retry"));
                        }
                        if name != snapshot.resolved_path.file_name() {
                            transaction.native_rename_book(&dir_id, hash, name)?;
                        }
                        publish()?;
                        observations::record_file(transaction, &dir_id, hash, &publication, observations::Revision::Retained)?;
                        if !thumbnail_set_exists {
                            transaction.native_request_thumbnail(hash)?;
                        }
                    }
                }
            }
            Ok(())
        })
    }

    pub fn native_directory_changes(&self) -> Result<Vec<DirId>, DatabaseError> {
        query_rows(|read| self.connection.directory_work_roots(read), |row| directory_id_column(row, 0)).map_err(Into::into)
    }

    pub fn native_directory_revision(&self) -> Result<i64, DatabaseError> {
        Ok(self.connection.query_row("SELECT tree_revision FROM local_scan_clock WHERE singleton=1", [], |row| row.get(0))?)
    }

    pub fn pending_directory_purges(&self) -> Result<Vec<(DirId, String)>, DatabaseError> {
        Ok(query_rows(|read| self.connection.native_directory_purges(read), |row| Ok((directory_id_column(row, 0)?, row.get(1)?)))?)
    }

    /// File cleanup and descendant moves must finish before removing the tree.
    pub fn directory_purge_ready(&self, directory: &DirId, relative: &str) -> Result<bool, DatabaseError> {
        if *directory == library_model::ROOT_DIR_ID || relative.is_empty() {
            return Ok(false);
        }
        Ok(self.connection.native_directory_purge_ready(&directory.to_string(), relative, &format!("{relative}/"), |row| row.get(0))?)
    }

    pub fn forget_purged_directory(&self, directory: &DirId, relative: &str) -> Result<(), DatabaseError> {
        self.connection.native_forget_purged_directory(&directory.to_string(), relative)?;
        Ok(())
    }

    /// The library-relative path of a live directory, empty at the root.
    pub fn native_directory_path(&self, directory: DirId) -> Result<Option<String>, DatabaseError> {
        directory_relative_path(&self.connection, &directory)
    }

    /// The library-relative path a book named `name` would occupy in `parent`,
    /// or `None` when `parent` is not a live directory. Callers combine this
    /// with their own library root to reach a filesystem path; this crate
    /// never resolves or touches the filesystem itself.
    pub fn native_book_path(&self, parent: DirId, name: &str) -> Result<Option<RelativeBookPath>, DatabaseError> {
        self.native_directory_path(parent)?.map(|folder| stored_placement_path(&folder, name)).transpose()
    }
}

pub(crate) fn file_work_snapshot(connection: &Connection, work: NativeFileWork) -> Result<Option<NativeFileWorkSnapshot>, DatabaseError> {
    let pending = book_file_work(connection, &work.book_id)?;
    if !pending.contains(&work) {
        return Ok(None);
    }
    let mut live_places = live_book_placements_in(connection, &work.book_id)?;
    live_places.sort_by(|left, right| left.2.cmp(&right.2));
    let projections = query_rows(|read| connection.native_file_projection_paths(&work.book_id, read), |row| Ok((row.get::<_, String>(0)?, stored_book_path_column(row, 1)?)))?;
    let (resolved_path, previous_path, staged_source) = match &work.change {
        Materialize(directory) => {
            let directory = directory.to_string();
            let Some((_, _, path, _)) = live_places.iter().find(|(dir, _, _, _)| dir == &directory) else { return Ok(None) };
            let previous = projections.iter().find(|(dir, _)| dir == &directory).map(|(_, path)| path.clone());
            (path.clone(), previous, false)
        }
        Remove(path) => {
            // A live membership may still need this source at its old physical path.
            let remembered = projections.iter().find(|(_, source)| source == path);
            let target = live_places.iter().find(|(_, _, live, _)| live == path).or_else(|| remembered.and_then(|(id, _)| live_places.iter().find(|(dir, _, _, _)| dir == id)));
            (path.clone(), None, target.is_some_and(|(_, _, live, _)| live != path))
        }
    };
    let live_book_paths: Vec<_> = live_places.into_iter().map(|(_, _, path, _)| path).collect();
    // Only obsolete physical sources can be moved; trashed placements retain their bytes.
    let movable_book_paths = pending.into_iter().filter_map(|work| if let Remove(path) = work.change { Some(path) } else { None }).filter(|path| !live_book_paths.contains(path)).collect();
    let canonical_hash = crate::content_identity::canonical_hash(connection, work.book_id)?;
    Ok(Some(NativeFileWorkSnapshot { work, resolved_path, previous_path, book_paths: projections.into_iter().map(|(_, relative)| relative).collect(), live_book_paths, movable_book_paths, staged_source, canonical_hash }))
}

/// Build an in-memory plan from logical placements and recorded physical files.
pub(crate) fn file_work(connection: &Connection) -> Result<Vec<NativeFileWork>, DatabaseError> {
    let books = query_rows(|read| connection.native_projected_books(read), |row| row.get::<_, BookId>(0))?;
    let mut files = Vec::new();
    for book in books {
        files.extend(book_file_work(connection, &book)?);
    }
    Ok(files)
}

pub(crate) fn book_file_work(connection: &Connection, hash: &BookId) -> Result<Vec<NativeFileWork>, DatabaseError> {
    let sources = query_rows(|read| connection.native_file_projection_paths(hash, read), |row| Ok((row.get::<_, String>(0)?, stored_book_path_column(row, 1)?)))?;
    let placements = live_book_placements_in(connection, hash)?;
    let mut destinations = Vec::new();
    let mut live_directories = Vec::new();
    let mut work = Vec::new();
    for (directory, _, path, downloaded) in placements {
        if !sources.is_empty() && (!downloaded || !sources.iter().any(|(dir, source)| dir == &directory && source == &path)) {
            work.push(NativeFileWork { book_id: *hash, change: Materialize(DirId::parse_str(&directory)?) });
        }
        live_directories.push(DirId::parse_str(&directory)?);
        destinations.push(path);
    }
    for (directory, path) in sources {
        let (retired, retained): (bool, bool) = connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM book WHERE content_hash=?1) OR NOT EXISTS(SELECT 1 FROM dir WHERE id=?2),
                EXISTS(SELECT 1 FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id JOIN dir d ON d.id=bd.dir_id
                WHERE b.content_hash=?1 AND bd.dir_id=?2 AND (b.deleted_at IS NOT NULL OR bd.trash_origin_dir_id IS NOT NULL OR d.deleted_at IS NOT NULL))",
            (hash, &directory),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if retired || (!retained && !destinations.is_empty() && !destinations.contains(&path)) {
            work.push(NativeFileWork { book_id: *hash, change: Remove(path) });
        }
    }
    if work.iter().any(|work| matches!(work.change, Remove(_))) {
        // A remembered destination may have disappeared since its observation.
        // Verify or rebuild live copies before retiring any remaining source.
        for directory in live_directories {
            let materialize = NativeFileWork { book_id: *hash, change: Materialize(directory) };
            if !work.contains(&materialize) {
                work.insert(0, materialize);
            }
        }
    }
    Ok(work)
}

// ---- directory ----
// Native directory snapshots and conditional materialization commits.

#[derive(Clone, Debug)]
pub struct NativeDirectorySnapshot {
    pub id: DirId,
    pub relative_path: String,
    pub projected_path: Option<String>,
    pub name: String,
    pub sibling_names: Vec<String>,
}

impl Database {
    pub fn native_directory_snapshot(&self, id: &DirId) -> Result<Option<NativeDirectorySnapshot>, DatabaseError> {
        let snapshot = self.connection.is_autocommit().then(|| self.connection.unchecked_transaction()).transpose()?;
        let Some(relative_path) = directory_relative_path(&self.connection, id)? else { return Ok(None) };
        let directory = query_last(
            |read| self.connection.native_directory_snapshot(id.to_string().as_str(), read),
            |row| {
                let sibling_names = query_rows(|read| self.connection.native_directory_sibling_names(text_column(row, 1)?, read), |row| row.get(0))?;
                Ok(NativeDirectorySnapshot { id: *id, relative_path: format!("/{relative_path}"), projected_path: row.get(0)?, name: row.get(2)?, sibling_names })
            },
        )?;
        if let Some(snapshot) = snapshot {
            snapshot.commit()?;
        }
        Ok(directory)
    }

    /// Physical locations remain recoverable after a directory is hidden or trashed.
    pub fn native_directory_projected_path(&self, id: &DirId) -> Result<Option<String>, DatabaseError> {
        use rusqlite::OptionalExtension;
        Ok(self.connection.observations_directory_path(&(id.to_string()), |row| row.get(0)).optional()?)
    }

    /// Remember an intermediate physical location independently of logical lifecycle.
    pub fn record_native_directory_staging(&self, id: &DirId, previous: &str, staged_path: &str) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            if self.native_directory_projected_path(id)?.as_deref() != Some(previous) {
                return Err(DatabaseError::from("directory physical location changed during staging"));
            }
            relocate_directory_projection(transaction, id, previous, staged_path)
        })
    }

    /// Validate the logical destination before publishing, then record physical facts.
    /// The callback reports whether the folder is physically materialized.
    pub fn complete_native_directory_change(&self, snapshot: NativeDirectorySnapshot, renamed_to: Option<&str>, publish: impl FnOnce() -> Result<bool, DatabaseError>) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            let Some(record) = self.native_directory_snapshot(&snapshot.id)? else {
                return Ok(());
            };
            if record.relative_path != snapshot.relative_path || record.projected_path != snapshot.projected_path || record.name != snapshot.name {
                return Err(DatabaseError::from("directory placement changed during reconciliation; resume next batch"));
            }
            let final_name = renamed_to.unwrap_or(&snapshot.name);
            if let Some(renamed_to) = renamed_to {
                if snapshot.id == library_model::ROOT_DIR_ID {
                    return Err(DatabaseError::from("the root directory is reserved"));
                }
                if transaction.native_directory_rename_conflict(snapshot.id.to_string().as_str(), renamed_to, |row| row.get(0))? {
                    return Err(DatabaseError::from("destination folder name is occupied; resume next batch"));
                }
                crate::sync::apply::registers::record_local(transaction, library_replica::LibraryStateEntry::DirectoryName { dir_id: snapshot.id, name: renamed_to.to_owned() })?;
                transaction.project()?;
            }
            if publish()? {
                let final_path = match snapshot.relative_path.rsplit_once('/') {
                    Some((parent, _)) if !parent.is_empty() => format!("{parent}/{final_name}"),
                    _ => format!("/{final_name}"),
                };
                let previous = snapshot.projected_path.as_deref().unwrap_or(&snapshot.relative_path);
                relocate_directory_projection(transaction, &snapshot.id, previous, &final_path)?;
            }
            Ok(())
        })
    }
}

fn directory_id_column(row: &Row<'_>, index: usize) -> rusqlite::Result<DirId> {
    parse_uuid_column(text_column(row, index)?, index)
}

/// Move remembered descendants and the folder itself together. Include the
/// separator so a move of /Shelf cannot change paths below /Shelfish.
fn relocate_directory_projection(connection: &Connection, id: &DirId, previous: &str, destination: &str) -> Result<(), DatabaseError> {
    if previous != destination {
        let prefix = format!("{}/", previous.trim_end_matches('/'));
        let replacement = format!("{destination}/");
        let upper = format!("{prefix}\u{10FFFF}");
        connection.native_move_projection_paths(&prefix, &replacement, &upper)?;
        connection.native_move_directory_projection_paths(&prefix, &replacement, &upper)?;
    }
    connection.native_set_directory_projection(&id.to_string(), destination)?;
    Ok(())
}

use crate::native::observations::ObservationsSql;

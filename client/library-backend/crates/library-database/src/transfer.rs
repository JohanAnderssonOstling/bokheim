//! Snapshots and reversible source removal for transfers to another library.
use crate::query_methods::{blob_column, optional_blob_column};
use crate::registration::BookRegistration;
use crate::stored_document;
use crate::transactions::WriteTransaction;
mod foliate_identity;
use self::foliate_identity::match_foliate_annotations;

use crate::sync::apply::registers::{canonical_value, has_canonical_value};
use crate::{Database, DatabaseError};
use book_inspection_contract::CachedPdfReader;
use book_model::{Annotation, PdfReaderMetadata};
use content_address::{BookId, ContentHash};
use library_model::{BookContent, DirId, LibraryFolderDestination, ROOT_DIR_ID, RelativeBookPath};
use library_replica::{BookAddition, LibraryStateEntry};
use rusqlite::{OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use sync_common::StateKey;
use uuid::Uuid;

pub(crate) fn cached_pdf_row(row: &Row<'_>, first: usize) -> Result<Option<CachedPdfReader>, DatabaseError> {
    let Some(checksum) = row.get::<_, Option<ContentHash>>(first)? else { return Ok(None) };
    let identity = row.get(first + 1)?;
    let Some(mut metadata) = stored_document::decode::<PdfReaderMetadata>(blob_column(row, first + 2)?).ok().filter(|metadata| metadata.valid_for(&identity)) else { return Ok(None) };
    metadata.book_id = BookId::from_initial_content(checksum);
    let toc = optional_blob_column(row, first + 3)?.map(stored_document::decode).transpose()?.unwrap_or_default();
    Ok(Some(CachedPdfReader { metadata, toc }))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferSelection {
    pub folders: Vec<DirId>,
    pub books: Vec<BookId>,
    pub source: Option<DirId>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferBook {
    pub book_id: BookId,
    pub directory: DirId,
    pub file_name: String,
    /// Direct selections go into the destination itself; tree placements keep their parent.
    pub direct: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPlan {
    pub selection: TransferSelection,
    pub roots: Vec<DirId>,
    /// Parents precede their children, including empty folders.
    pub folders: Vec<LibraryFolderDestination>,
    pub books: Vec<TransferBook>,
}
/// Optional reader state prepared before the book import commits.
#[derive(Default)]
pub struct ReaderImportState {
    pub reading: Option<library_replica::ReadingPositionState>,
    pub chapter_read: Option<book_model::ChapterReadStatus>,
    pub annotations: Vec<Annotation>,
    pub foliate_annotations: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BookTransferState {
    pub book_id: BookId,
    pub byte_checksum: Option<ContentHash>,
    pub addition: BookAddition,
    pub reading: Option<LibraryStateEntry>,
    pub chapter_read: Option<LibraryStateEntry>,
    pub annotations: Vec<Annotation>,
}

/// Transfer state and remembered local paths from the same database snapshot.
pub struct LocalBookMetadata {
    pub content: BookContent,
    pub state: BookTransferState,
    pub paths: Vec<RelativeBookPath>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportedBook {
    pub book_id: BookId,
    pub created: bool,
}

impl BookTransferState {
    /// Transfer metadata must belong to the stable source identity.
    pub fn validate(&self) -> Result<(), DatabaseError> {
        if self.addition.pdf.as_ref().is_some_and(|pdf| !pdf.valid_for(&self.book_id)) {
            return Err(DatabaseError::from("transferred PDF metadata does not match the source"));
        }
        if self.addition.navigation.as_ref().and_then(|navigation| navigation.tracks.as_ref()).is_some_and(|tracks| !tracks.valid_for(&self.book_id)) {
            return Err(DatabaseError::from("transferred audio index does not match the source"));
        }
        for (entry, kind) in [(&self.reading, "reading_position"), (&self.chapter_read, "chapter_read_status")] {
            if entry.as_ref().is_some_and(|entry| entry.book() != Some(self.book_id) || entry.kind() != kind) {
                return Err(DatabaseError::from("transferred reading state does not match the source"));
            }
        }
        for annotation in &self.annotations {
            if annotation.book_id != self.book_id {
                return Err(DatabaseError::from("transferred annotation does not match the source"));
            }
        }
        Ok(())
    }
}
impl Database {
    /// Register a validated transfer, merge reader state, and clear missing file records.
    pub fn register_transferred_book(&self, mut registration: BookRegistration, source: BookTransferState, missing_files: Vec<RelativeBookPath>) -> Result<bool, DatabaseError> {
        let BookTransferState { book_id, addition, reading, chapter_read, annotations, .. } = source;
        if book_id != registration.book_id || addition.facts.format != registration.format {
            return Err(DatabaseError::from("transferred book identity does not match its bytes"));
        }
        registration.metadata = Some(addition);
        let published_path = registration.published.relative_path.clone();
        self.write(|tx| {
            let created = tx.register_book(registration, |_, metadata| Ok(metadata))?;
            merge_transfer_progress(tx, book_id, reading, chapter_read, annotations)?;
            for path in missing_files.iter().filter(|path| path.as_str().trim_start_matches('/') != published_path.trim_start_matches('/')) {
                crate::native::observations::forget_file_at_path(tx, &book_id, path)?;
            }
            Ok(created)
        })
    }

    /// Active contents only; copying storage never mutates this source.
    pub fn storage_copy_plan(&self) -> Result<TransferPlan, DatabaseError> {
        self.with_read_snapshot(|| {
            let folders = self.folder_destinations()?.into_iter().filter(|folder| folder.parent_id == Some(ROOT_DIR_ID)).map(|folder| folder.id).collect();
            let mut query = self.connection.prepare("SELECT b.content_hash FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE bd.dir_id=?1 AND bd.deleted_at IS NULL AND b.deleted_at IS NULL ORDER BY b.content_hash")?;
            let books = query.query_map([ROOT_DIR_ID.to_string()], |row| row.get(0))?.collect::<Result<Vec<_>, _>>()?;
            let selection = TransferSelection { folders, books, source: Some(ROOT_DIR_ID) };
            if selection.folders.is_empty() && selection.books.is_empty() {
                return Ok(TransferPlan { selection, roots: Vec::new(), folders: Vec::new(), books: Vec::new() });
            }
            self.transfer_plan_inner(selection)
        })
    }

    /// Retain an existing destination placement's name when the same hash is imported again.
    pub fn transfer_destination_name(&self, hash: &BookId, directory: &DirId) -> Result<Option<String>, DatabaseError> {
        Ok(self
            .connection
            .query_row(
                "SELECT bd.file_name FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE bd.dir_id=?1 AND b.content_hash=?2 AND bd.deleted_at IS NULL AND b.deleted_at IS NULL AND bd.file_name IS NOT NULL",
                rusqlite::params![directory.to_string(), hash],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn transfer_plan(&self, selection: TransferSelection) -> Result<TransferPlan, DatabaseError> {
        self.with_read_snapshot(|| self.transfer_plan_inner(selection))
    }
    fn transfer_plan_inner(&self, selection: TransferSelection) -> Result<TransferPlan, DatabaseError> {
        if selection.folders.contains(&ROOT_DIR_ID) || (selection.folders.is_empty() && selection.books.is_empty()) {
            return Err(DatabaseError::from("select books or folders to transfer"));
        }
        let all = self.folder_destinations()?;
        let by_id: HashMap<_, _> = all.iter().map(|folder| (folder.id, folder)).collect();
        let selected: HashSet<_> = selection.folders.iter().copied().collect();
        let mut roots = Vec::new();
        let mut scope = HashSet::new();
        for id in &selection.folders {
            let folder = by_id.get(id).ok_or_else(|| DatabaseError::from("source folder is unavailable"))?;
            let mut parent = folder.parent_id;
            let mut nested = false;
            let mut visited = HashSet::new();
            while let Some(id) = parent {
                if !visited.insert(id) {
                    return Err(DatabaseError::from("invalid source folder hierarchy"));
                }
                if selected.contains(&id) {
                    nested = true;
                    break;
                }
                parent = by_id.get(&id).and_then(|folder| folder.parent_id);
            }
            if !nested && scope.insert(*id) {
                roots.push(*id);
            }
        }
        let mut folders: Vec<_> = roots.iter().map(|id| (*by_id[id]).clone()).collect();
        if !folders.is_empty() {
            // Keep sibling order from the destination list without rescanning
            // the whole library for each folder reached by the breadth-first walk.
            let mut children = HashMap::<DirId, Vec<&LibraryFolderDestination>>::new();
            for folder in &all {
                if let Some(parent) = folder.parent_id {
                    children.entry(parent).or_default().push(folder);
                }
            }
            let mut index = 0;
            while index < folders.len() {
                for &folder in children.get(&folders[index].id).into_iter().flatten() {
                    if scope.insert(folder.id) {
                        folders.push(folder.clone());
                    }
                }
                index += 1;
            }
        }
        let mut statement = self.connection.prepare_cached(
            "WITH selected(book_row_id,dir_id) AS (
            SELECT bd.book_row_id,bd.dir_id FROM json_each(?1) requested JOIN book_dir bd ON bd.dir_id=requested.value
            UNION
            SELECT bd.book_row_id,bd.dir_id FROM json_each(?2) requested JOIN book b ON b.content_hash=unhex(requested.value) JOIN book_dir bd ON bd.book_row_id=b.row_id
        )
        SELECT b.content_hash,bd.dir_id,bd.file_name FROM selected
        JOIN book_dir bd ON bd.book_row_id=selected.book_row_id AND bd.dir_id=selected.dir_id
        JOIN book b ON b.row_id=bd.book_row_id JOIN dir d ON d.id=bd.dir_id
        WHERE bd.deleted_at IS NULL AND b.deleted_at IS NULL AND d.deleted_at IS NULL
        ORDER BY bd.dir_id,b.content_hash",
        )?;
        let scope_json = serde_json::to_string(&scope)?;
        let books_json = serde_json::to_string(&selection.books)?;
        enum SelectedPlacement {
            Missing,
            Included,
            Direct(TransferBook),
        }
        let mut selected_books: HashMap<_, _> = selection.books.iter().map(|hash| (*hash, SelectedPlacement::Missing)).collect();
        let mut books = Vec::new();
        let mut rows = statement.query(rusqlite::params![scope_json, books_json])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(1)?;
            let directory = id.parse().map_err(|error| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error)))?;
            let book_id = row.get(0)?;
            let file_name = match row.get::<_, Option<String>>(2)? {
                Some(name) => name,
                None => crate::placements::proposed_book_file_name(&self.connection, &book_id)?,
            };
            let mut placement = TransferBook { book_id, directory, file_name, direct: false };
            let in_tree = scope.contains(&placement.directory);
            // SQL orders source placements. Keep the first matching one even
            // when it is already covered by a selected folder.
            if selection.source.is_none_or(|source| source == placement.directory)
                && let Some(selected) = selected_books.get_mut(&placement.book_id)
                && matches!(selected, SelectedPlacement::Missing)
            {
                if !in_tree {
                    placement.direct = true;
                    *selected = SelectedPlacement::Direct(placement);
                    continue;
                }
                *selected = SelectedPlacement::Included;
            }
            if in_tree {
                books.push(placement);
            }
        }
        for hash in &selection.books {
            let selected = selected_books.get_mut(hash).expect("selected book");
            match std::mem::replace(selected, SelectedPlacement::Included) {
                SelectedPlacement::Missing => return Err(DatabaseError::from("source book placement is unavailable")),
                SelectedPlacement::Included => {}
                SelectedPlacement::Direct(placement) => books.push(placement),
            }
        }
        Ok(TransferPlan { selection, roots, folders, books })
    }
    /// Revalidate and remove the entire source selection in one transaction.
    /// Copying a stale snapshot never discards changes made during the transfer.
    pub fn remove_transferred_selection(&self, plan: &TransferPlan) -> Result<(), DatabaseError> {
        self.write(|tx| {
            if self.transfer_plan_inner(plan.selection.clone())? != *plan {
                return Err(DatabaseError::from("source changed while copying; copied items were kept and the source was left unchanged"));
            }
            for root in &plan.roots {
                crate::placements::trash_directory_in(tx, root)?;
                tx.project()?;
            }
            for book in plan.books.iter().filter(|book| book.direct) {
                crate::placements::remove_book_placement_in(tx, &book.book_id, &book.directory)?;
            }
            Ok(())
        })
    }
    pub fn local_book_metadata(&self, hash: BookId) -> Result<LocalBookMetadata, DatabaseError> {
        self.with_read_snapshot(|| Ok(LocalBookMetadata { content: self.book_content(hash)?, state: self.book_transfer_state_in_snapshot(hash)?, paths: self.book_paths(&hash)? }))
    }

    /// Reuse reader geometry/navigation only for the exact previously inspected bytes.
    pub fn cached_pdf_reader(&self, checksum: ContentHash) -> Result<Option<CachedPdfReader>, DatabaseError> {
        self.connection.query_row("SELECT byte_hash,book_id,metadata,CAST(toc_json AS BLOB) FROM reusable_pdf_reader WHERE byte_hash=?1", [checksum], |row| Ok(cached_pdf_row(row, 0))).optional()?.transpose().map(Option::flatten)
    }

    pub(crate) fn book_addition_in_snapshot(&self, hash: BookId) -> Result<BookAddition, DatabaseError> {
        let value = canonical_value(&self.connection, "book_add", &StateKey::Book(hash), "")?.ok_or_else(|| DatabaseError::from("source book metadata is unavailable"))?;
        let (book_id, addition) = match value {
            LibraryStateEntry::BookAdd { book_id, value } => (book_id, value),
            _ => return Err(DatabaseError::from("source book metadata is invalid")),
        };
        if hash != book_id {
            return Err(DatabaseError::from("source book identity is invalid"));
        }
        Ok(addition)
    }

    /// Prefer a live local revision, falling back to immutable server bytes.
    pub fn transfer_byte_checksum(&self, hash: BookId) -> Result<Option<ContentHash>, DatabaseError> {
        Ok(self.connection.query_row("SELECT f.byte_hash FROM local_file_content f JOIN book b ON b.content_hash=f.book_id JOIN book_dir d ON d.book_row_id=b.row_id AND d.dir_id=f.dir_id WHERE f.book_id=?1 AND d.deleted_at IS NULL AND d.is_downloaded=1 ORDER BY f.dir_id LIMIT 1", [hash], |row| row.get::<_,ContentHash>(0)).optional()?
            .or(crate::content_identity::canonical_hash(&self.connection, hash)?))
    }

    fn book_transfer_state_in_snapshot(&self, hash: BookId) -> Result<BookTransferState, DatabaseError> {
        let addition = self.book_addition_in_snapshot(hash)?;
        let reading = canonical_value(&self.connection, "reading_position", &StateKey::Book(hash), "")?;
        let chapter_read = canonical_value(&self.connection, "chapter_read_status", &StateKey::Book(hash), "")?;
        let byte_checksum = self.transfer_byte_checksum(hash)?;
        let state = BookTransferState { book_id: hash, byte_checksum, addition, reading, chapter_read, annotations: self.annotations(hash)? };
        Ok(state)
    }
}

/// Reconcile only explicit Foliate adapter imports, inside the same transaction
/// as their placement/reader state. General transfers preserve existing edits.
pub(crate) fn reconcile_reader_annotations(tx: &WriteTransaction<'_>, book_id: BookId, annotations: &mut Vec<Annotation>) -> Result<(), DatabaseError> {
    use crate::sync::apply::registers::record_local;
    if annotations.is_empty() {
        return Ok(());
    }
    let mut query = tx.prepare("SELECT a.body FROM annotation a JOIN book b ON b.row_id=a.book_row_id WHERE b.content_hash=?1 ORDER BY a.id")?;
    let bodies = query.query_map([book_id], |row| row.get::<_, Vec<u8>>(0))?.collect::<Result<Vec<_>, _>>()?;
    let history = bodies.iter().map(|body| stored_document::decode::<Annotation>(body)).collect::<Result<Vec<_>, _>>()?;
    let matched = match_foliate_annotations(annotations, &history);
    for (annotation, matched) in annotations.iter_mut().zip(matched) {
        let Some(index) = matched else {
            continue;
        };
        let current = &history[index];
        annotation.id = current.id.clone();
        // A re-import never restores a tombstone or overwrites a local note,
        // style, or color edit. Only a newer external location can advance.
        if !current.deleted && annotation.modified_at > current.modified_at && annotation.anchor.epub_cfi_value() != current.anchor.epub_cfi_value() {
            let mut moved = current.clone();
            moved.anchor = annotation.anchor.clone();
            moved.exact_text = annotation.exact_text.clone();
            moved.toc_ordinal = annotation.toc_ordinal;
            moved.progress = annotation.progress;
            moved.modified_at = annotation.modified_at;
            record_local(tx, LibraryStateEntry::Annotation { value: moved })?;
        }
    }
    Ok(())
}

pub(crate) fn apply_reader_state(tx: &WriteTransaction<'_>, book_id: BookId, mut reader: ReaderImportState) -> Result<(), DatabaseError> {
    if reader.foliate_annotations {
        reconcile_reader_annotations(tx, book_id, &mut reader.annotations)?;
    }
    let reading = reader.reading.map(|value| LibraryStateEntry::ReadingPosition { book_id, value });
    let chapter_read = reader.chapter_read.map(|value| LibraryStateEntry::ChapterReadStatus { book_id, value });
    merge_transfer_progress(tx, book_id, reading, chapter_read, reader.annotations)
}

pub(crate) fn merge_transfer_progress(tx: &WriteTransaction<'_>, book: BookId, reading: Option<LibraryStateEntry>, chapter_read: Option<LibraryStateEntry>, annotations: Vec<Annotation>) -> Result<(), DatabaseError> {
    use crate::sync::apply::registers::record_local;
    for (entry, kind) in [(reading, "reading_position"), (chapter_read, "chapter_read_status")] {
        if let Some(entry) = entry {
            if entry.book() != Some(book) || entry.kind() != kind {
                return Err(DatabaseError::from("invalid transferred reading state"));
            }
            if !has_canonical_value(tx, kind, &StateKey::Book(book), "")? {
                record_local(tx, entry)?;
            }
        }
    }
    for mut annotation in annotations {
        if annotation.book_id != book {
            return Err(DatabaseError::from("invalid transferred annotation"));
        }
        let original_id = annotation.id.clone();
        for attempt in 0_u64.. {
            match canonical_value(tx, "annotation", &StateKey::Text(annotation.id.clone()), "")? {
                None => {
                    record_local(tx, LibraryStateEntry::Annotation { value: annotation })?;
                    break;
                }
                Some(existing) => {
                    if existing.book() == Some(book) {
                        if let LibraryStateEntry::Annotation { mut value } = existing {
                            // Re-import can enrich notes created before TOC
                            // matching existed, preserving edits and deletions.
                            if !value.deleted && value.toc_ordinal.is_none() && annotation.toc_ordinal.is_some() && value.anchor == annotation.anchor {
                                value.toc_ordinal = annotation.toc_ordinal;
                                record_local(tx, LibraryStateEntry::Annotation { value })?;
                            }
                        }
                        break;
                    }
                    // Annotation keys belong to the library, while provider
                    // copies receive new book identities. Keep the original
                    // note and give this copy a stable key so retries also
                    // preserve edits or deletion of the destination note.
                    annotation.id = Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("bokheim/transfer-annotation/{book}/{original_id}/{attempt}").as_bytes()).to_string();
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registration::IngestionSql;
    use book_model::{AnnotationAnchor, AnnotationStyle};

    #[test]
    fn copying_a_note_to_another_identity_preserves_both_notes_and_retries_do_not_restore_deleted_copies() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let original = BookId::from_initial_content((blake3::hash(b"original")).into());
        let destination = BookId::from_initial_content((blake3::hash(b"copy")).into());
        db.write(|tx| {
            tx.ingestion_ensure_book(&original)?;
            tx.ingestion_ensure_book(&destination)?;
            Ok(())
        })
        .unwrap();
        let note = Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: None,
            id: "shared-note".into(),
            book_id: original,
            anchor: AnnotationAnchor::epub_cfi("epubcfi(/6/2)"),
            exact_text: "Text".into(),
            style: AnnotationStyle::Underline,
            color: 0xffffff,
            note: "Original note".into(),
            created_at: 7,
            toc_ordinal: None,
            progress: Some(book_model::ReadProgress::new(42.0).unwrap()),
            modified_at: 9,
            deleted: false,
        };
        db.upsert_annotation(&note).unwrap();
        let mut copy = note.clone();
        copy.book_id = destination;
        db.write(|tx| merge_transfer_progress(tx, destination, None, None, vec![copy.clone()])).unwrap();
        assert_eq!(db.annotations(original).unwrap(), vec![note.clone()]);
        let mut copied = db.annotations(destination).unwrap().pop().unwrap();
        assert_ne!(copied.id, note.id);
        let mut expected = copy.clone();
        expected.id = copied.id.clone();
        assert_eq!(copied, expected);

        copied.note = "Edited copy".into();
        copied.modified_at = 10;
        db.upsert_annotation(&copied).unwrap();
        db.write(|tx| merge_transfer_progress(tx, destination, None, None, vec![copy.clone()])).unwrap();
        assert_eq!(db.annotations(destination).unwrap(), vec![copied.clone()]);
        db.delete_annotation(&copied.id, 11).unwrap();
        db.write(|tx| merge_transfer_progress(tx, destination, None, None, vec![copy.clone()])).unwrap();
        // The canonical tombstone still owns the generated key.
        assert!(db.annotations(destination).unwrap().is_empty());
        assert_eq!(db.annotations(original).unwrap(), vec![note]);
    }
}

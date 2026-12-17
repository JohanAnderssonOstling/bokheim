//! Stable book references and independently verified byte revisions.

use crate::CommittedChange;
use crate::query_methods::fingerprint_column;
use crate::{Database, DatabaseError};
use book_inspection_contract::PdfSourceIdentity;
use book_model::{BookFormat, PdfReaderMetadata};
use content_address::{BookId, ContentHash};
use library_model::{BookContent, DirId, ObservedBookContent};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn record_alias(connection: &Connection, book: BookId, checksum: ContentHash) -> Result<(), DatabaseError> {
    connection.execute("INSERT OR IGNORE INTO local_content_alias(byte_hash,book_id) VALUES(?1,?2)", params![checksum, book])?;
    Ok(())
}

pub(crate) fn canonical_hash(connection: &Connection, book: BookId) -> Result<Option<ContentHash>, DatabaseError> {
    Ok(connection.query_row("SELECT canonical_hash FROM book_content WHERE book_id=?1", [book], |row| row.get(0)).optional()?)
}

pub(crate) fn book_content(connection: &Connection, book: BookId) -> Result<BookContent, DatabaseError> {
    let checksums =
        connection.prepare_cached("SELECT byte_hash FROM local_content_alias WHERE book_id=?1 UNION SELECT canonical_hash FROM book_content WHERE book_id=?1 ORDER BY 1")?.query_map([book], |row| row.get(0))?.collect::<Result<_, _>>()?;
    let recordings = connection.prepare_cached("SELECT content_hash FROM local_audiobook_content WHERE book_id=?1 ORDER BY content_hash")?.query_map([book], |row| row.get(0))?.collect::<Result<_, _>>()?;
    Ok(BookContent { checksums, recordings })
}

/// An embedded marker is a hint for locating the original revision. It may
/// constrain an upload, but only a verified server revision becomes canonical.
pub(crate) fn expected_hash(connection: &Connection, book: BookId) -> Result<Option<ContentHash>, DatabaseError> {
    Ok(connection.query_row("SELECT COALESCE(c.canonical_hash,b.origin_checksum) FROM book b LEFT JOIN book_content c ON c.book_id=b.content_hash WHERE b.content_hash=?1", [book], |row| row.get(0)).optional()?.flatten())
}

pub(crate) fn record_origin(connection: &Connection, book: BookId, source: Option<PdfSourceIdentity>) -> Result<(), DatabaseError> {
    if let Some(source) = source.filter(|source| source.book_id == book)
        && let Some(checksum) = source.canonical_hash
    {
        connection.execute("UPDATE book SET origin_checksum=?2 WHERE content_hash=?1 AND origin_checksum IS NULL AND NOT EXISTS(SELECT 1 FROM book_content WHERE book_id=?1)", params![book, checksum])?;
    }
    Ok(())
}

pub(crate) fn freeze_content(connection: &Connection, book: BookId, checksum: ContentHash, size_bytes: Option<u64>) -> Result<(), DatabaseError> {
    if canonical_hash(connection, book)?.is_some_and(|current| current != checksum) {
        return Err(DatabaseError::from("the uploaded content hash of a book cannot change"));
    }
    let size_bytes = size_bytes.map(i64::try_from).transpose()?;
    let stored_size: Option<i64> = connection.query_row("SELECT size_bytes FROM book_content WHERE book_id=?1", [book], |row| row.get(0)).optional()?.flatten();
    if size_bytes.is_some_and(|size| size <= 0) || stored_size.zip(size_bytes).is_some_and(|(stored, size)| stored != size) {
        return Err(DatabaseError::from("the uploaded byte length of a book cannot change"));
    }
    connection
        .execute("INSERT INTO book_content(book_id,canonical_hash,size_bytes) VALUES(?1,?2,?3) ON CONFLICT(book_id) DO UPDATE SET size_bytes=COALESCE(book_content.size_bytes,excluded.size_bytes)", params![book, checksum, size_bytes])?;
    connection.execute("UPDATE book_transfer SET upload_checksum=?2,upload_size=COALESCE(?3,upload_size) WHERE content_hash=?1 AND upload_id IS NOT NULL", params![book, checksum, size_bytes])?;
    connection.execute("UPDATE book SET origin_checksum=NULL,size_bytes=COALESCE(size_bytes,?2) WHERE content_hash=?1 AND (origin_checksum IS NOT NULL OR (size_bytes IS NULL AND ?2 IS NOT NULL))", params![book, size_bytes])?;
    record_alias(connection, book, checksum)
}

pub(crate) fn observe_content(connection: &Connection, book: BookId, directory: DirId, checksum: ContentHash) -> Result<(), DatabaseError> {
    record_alias(connection, book, checksum)?;
    connection.execute("INSERT INTO local_file_content(book_id,dir_id,byte_hash) VALUES(?1,?2,?3) ON CONFLICT(book_id,dir_id) DO UPDATE SET byte_hash=excluded.byte_hash", params![book, directory.to_string(), checksum])?;
    Ok(())
}

/// Prefer a unique live identity, or a unique deleted identity when no live one exists.
/// The caller decides whether that identity can be restored.
fn unique_content_book(books: &[(BookId, bool)]) -> Option<BookId> {
    match books {
        [(book, _)] | [(book, false), (_, true)] => Some(*book),
        _ => None,
    }
}

impl Database {
    /// Imports and scans share identity resolution. An unchanged audiobook
    /// placement takes precedence over byte aliases; the recording fingerprint
    /// identifies a book independently of its archive packaging. PDF markers
    /// are considered only for ordinary byte-backed content.
    pub fn resolve_observed_content(&self, content: ObservedBookContent, source: Option<PdfSourceIdentity>, known: Option<BookId>) -> Result<BookId, DatabaseError> {
        match content {
            ObservedBookContent::File(checksum) => self.resolve_scanned_content(checksum, source),
            ObservedBookContent::Audiobook { content_hash, archive_checksum } => {
                let known = match (known, archive_checksum) {
                    (Some(known), _) => Some(known),
                    (None, Some(bytes)) => self.book_for_local_content(bytes)?,
                    (None, None) => None,
                };
                self.resolve_audiobook_content(content_hash, known)
            }
        }
    }

    /// A recording fingerprint is not a checksum of its ZIP packaging. A
    /// byte-verified archive or unchanged placement can retain its stable ID.
    pub fn resolve_audiobook_content(&self, checksum: ContentHash, known: Option<BookId>) -> Result<BookId, DatabaseError> {
        if let Some(known) = known {
            let present = self.connection.query_row("SELECT EXISTS(SELECT 1 FROM book WHERE content_hash=?1 AND format=?2)", params![known, BookFormat::Mp3Folder as i64], |row| row.get::<_, bool>(0))?;
            if present {
                return Ok(known);
            }
        }
        let mut query = self.connection.prepare_cached("SELECT a.book_id,b.deleted_at IS NOT NULL FROM local_audiobook_content a JOIN book b ON b.content_hash=a.book_id WHERE a.content_hash=?1 ORDER BY b.deleted_at IS NOT NULL LIMIT 2")?;
        let books = query.query_map([checksum], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(unique_content_book(&books).unwrap_or_else(|| BookId::from_initial_content(checksum)))
    }

    /// A stored checksum is valid for a destination only at its observed revision.
    pub fn local_content_revision(&self, book: BookId, directory: DirId, checksum: ContentHash) -> Result<Option<u64>, DatabaseError> {
        Ok(self.connection.query_row("SELECT d.local_hash FROM local_file_content f JOIN book b ON b.content_hash=f.book_id JOIN book_dir d ON d.book_row_id=b.row_id AND d.dir_id=f.dir_id WHERE f.book_id=?1 AND f.dir_id=?2 AND f.byte_hash=?3 AND d.deleted_at IS NULL AND d.is_downloaded=1 AND d.local_hash IS NOT NULL", params![book, directory.to_string(), checksum], |row| fingerprint_column(row, 0)).optional()?.flatten())
    }
    pub fn resolve_scanned_content(&self, checksum: ContentHash, source: Option<PdfSourceIdentity>) -> Result<BookId, DatabaseError> {
        if let Some(book) = self.book_for_local_content(checksum)? {
            return Ok(book);
        }
        if let Some(source) = source {
            let known: Option<(Option<i64>, Option<i64>)> = self.connection.query_row("SELECT format,deleted_at FROM book WHERE content_hash=?1", [source.book_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
            if let Some((format, _)) = known {
                let canonical = canonical_hash(&self.connection, source.book_id)?;
                if format == Some(BookFormat::Pdf as i64) && canonical.zip(source.canonical_hash).is_none_or(|(known, hint)| known == hint) {
                    return Ok(source.book_id);
                }
            } else if known.is_none() {
                // A recovered marker supplies only the stable key. Its claimed
                // canonical hash is confirmed separately by sync or download.
                return Ok(source.book_id);
            }
        }
        Ok(BookId::from_initial_content(checksum))
    }

    pub fn confirm_uploaded_content_with_pdf(&self, book: BookId, checksum: ContentHash, size_bytes: Option<u64>, pdf: Option<PdfReaderMetadata>) -> Result<(), DatabaseError> {
        self.write(|tx| {
            use crate::sync::apply::registers::{canonical_value, record_local};
            use library_replica::LibraryStateEntry;
            use sync_common::StateKey;
            let mut size_bytes = size_bytes;
            let mut pdf = pdf;
            if let Some(LibraryStateEntry::BookContent { size_bytes: known_size, pdf: known_pdf, .. }) = canonical_value(tx, "book_content", &StateKey::Book(book), "")? {
                size_bytes = known_size.or(size_bytes);
                pdf = known_pdf.or(pdf);
            }
            freeze_content(tx, book, checksum, size_bytes)?;
            record_local(tx, LibraryStateEntry::BookContent { book_id: book, checksum, size_bytes, pdf })?;
            tx.execute("UPDATE book_transfer SET server_has_book=1,upload_id=NULL,upload_size=NULL,upload_checksum=NULL WHERE content_hash=?1", [book])?;
            tx.changed(CommittedChange::Contents);
            Ok(())
        })
    }

    pub fn book_content(&self, book: BookId) -> Result<BookContent, DatabaseError> {
        book_content(&self.connection, book)
    }

    pub fn canonical_content_hash(&self, book: BookId) -> Result<Option<ContentHash>, DatabaseError> {
        canonical_hash(&self.connection, book)
    }

    /// Whether this exact revision has been observed for the registered book.
    pub fn book_has_content_revision(&self, book: BookId, checksum: ContentHash) -> Result<bool, DatabaseError> {
        Ok(self.connection.query_row("SELECT EXISTS(SELECT 1 FROM local_content_alias WHERE book_id=?1 AND byte_hash=?2)", params![book, checksum], |row| row.get(0))?)
    }

    /// A hash can belong to multiple logical books (particularly provider
    /// files). Ambiguous hashes require a placement or an embedded identity.
    pub fn book_for_local_content(&self, checksum: ContentHash) -> Result<Option<BookId>, DatabaseError> {
        let mut query = self.connection.prepare_cached("SELECT a.book_id,b.deleted_at IS NOT NULL FROM local_content_alias a JOIN book b ON b.content_hash=a.book_id WHERE a.byte_hash=?1 ORDER BY b.deleted_at IS NOT NULL LIMIT 2")?;
        let books = query.query_map([checksum], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(unique_content_book(&books))
    }

    pub fn local_content_hash(&self, book: BookId, directory: DirId) -> Result<Option<ContentHash>, DatabaseError> {
        Ok(self.connection.query_row("SELECT f.byte_hash FROM local_file_content f JOIN book b ON b.content_hash=f.book_id JOIN book_dir d ON d.book_row_id=b.row_id AND d.dir_id=f.dir_id WHERE f.book_id=?1 AND f.dir_id=?2 AND d.deleted_at IS NULL AND d.is_downloaded=1", params![book, directory.to_string()], |row| row.get(0)).optional()?)
    }

    /// Called after an intentional local PDF annotation write. Reader state
    /// continues to use `book`; this write never authors synchronized state.
    pub fn record_local_annotation_export(&self, book: BookId, directory: DirId, checksum: ContentHash, fingerprint: u64, size_bytes: u64) -> Result<(), DatabaseError> {
        self.write(|tx| {
            let updated = tx.execute(
                "UPDATE book_dir SET local_hash=?3,size_bytes=?4,is_downloaded=1 WHERE book_row_id=(SELECT row_id FROM book WHERE content_hash=?1) AND dir_id=?2 AND deleted_at IS NULL",
                params![book, directory.to_string(), fingerprint.to_le_bytes(), i64::try_from(size_bytes)?],
            )?;
            if updated != 1 {
                return Err(DatabaseError::from("annotation export placement is no longer present"));
            }
            observe_content(tx, book, directory, checksum)?;
            // A pending first upload follows the edited bytes. Once uploaded,
            // all later revisions stay local and cannot requeue the book.
            if expected_hash(tx, book)?.is_none() {
                use crate::shared_sql::SharedSql;
                tx.shared_scanner_enqueue_upload(&book, i64::try_from(size_bytes)?)?;
                tx.execute("UPDATE book_transfer SET upload_checksum=?2 WHERE content_hash=?1", params![book, checksum])?;
            }
            tx.execute("UPDATE local_file_projection SET physical_size_bytes=?3 WHERE content_hash=?1 AND dir_id=?2", params![book, directory.to_string(), i64::try_from(size_bytes)?])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{Annotation, AnnotationAnchor, AnnotationStyle, BookFormat, PdfAnnotationAnchor};
    use library_model::ROOT_DIR_ID;

    fn hash(bytes: &[u8]) -> ContentHash {
        blake3::hash(bytes).into()
    }

    fn library() -> (Database, BookId) {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let book = BookId::from_initial_content((hash(b"original PDF")).into());
        db.connection.execute("INSERT INTO book(content_hash,format,title) VALUES(?1,?2,'Book')", params![book, BookFormat::Pdf as i64]).unwrap();
        db.connection.execute("INSERT INTO book_dir(book_row_id,dir_id,file_name,local_hash,is_downloaded) SELECT row_id,?2,'Book.pdf',X'0100000000000000',1 FROM book WHERE content_hash=?1", params![book, ROOT_DIR_ID.to_string()]).unwrap();
        db.connection.execute("INSERT INTO book_transfer(content_hash,upload_id,upload_size) VALUES(?1,1,100)", [book]).unwrap();
        observe_content(&db.connection, book, ROOT_DIR_ID, hash(b"original PDF")).unwrap();
        (db, book)
    }

    #[test]
    fn local_revisions_preserve_book_references_and_freeze_only_uploaded_bytes() {
        let (db, book) = library();
        let annotation = Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: None,
            id: "note".into(),
            book_id: book,
            anchor: AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(0, vec![])),
            exact_text: "quote".into(),
            style: AnnotationStyle::Highlight,
            color: 0xffff00,
            note: "my note".into(),
            created_at: 1,
            modified_at: 1,
            toc_ordinal: None,
            progress: None,
            deleted: false,
        };
        db.upsert_annotation(&annotation).unwrap();
        let row: i64 = db.connection.query_row("SELECT row_id FROM book WHERE content_hash=?1", [book], |r| r.get(0)).unwrap();
        let pre_upload = hash(b"PDF with annotations before upload");
        db.record_local_annotation_export(book, ROOT_DIR_ID, pre_upload, 2, 200).unwrap();
        assert_eq!(db.canonical_content_hash(book).unwrap(), None);
        assert_eq!(db.local_content_hash(book, ROOT_DIR_ID).unwrap(), Some(pre_upload));
        assert_eq!(db.book_upload_snapshot(&book).unwrap().intent.unwrap().byte_checksum, Some(pre_upload));
        db.confirm_uploaded_content_with_pdf(book, pre_upload, Some(200), None).unwrap();
        let outbox: i64 = db.connection.query_row("SELECT count(*) FROM sync_outbox", [], |r| r.get(0)).unwrap();
        let post_upload = hash(b"PDF with additional local annotations");
        db.record_local_annotation_export(book, ROOT_DIR_ID, post_upload, 3, 300).unwrap();
        assert_eq!(db.canonical_content_hash(book).unwrap(), Some(pre_upload));
        assert_eq!(db.local_content_hash(book, ROOT_DIR_ID).unwrap(), Some(post_upload));
        assert_eq!(db.book_for_local_content(post_upload).unwrap(), Some(book));
        assert_eq!(db.book_for_local_content(pre_upload).unwrap(), Some(book));
        assert!(db.book_upload_snapshot(&book).unwrap().intent.is_none());
        assert_eq!(db.annotations(book).unwrap(), vec![annotation]);
        assert_eq!(db.connection.query_row("SELECT row_id FROM book WHERE content_hash=?1", [book], |r| r.get::<_, i64>(0)).unwrap(), row);
        assert_eq!(db.connection.query_row("SELECT count(*) FROM sync_outbox", [], |r| r.get::<_, i64>(0)).unwrap(), outbox);
        assert!(db.confirm_uploaded_content_with_pdf(book, post_upload, None, None).is_err());
        assert_eq!(db.canonical_content_hash(book).unwrap(), Some(pre_upload));
        assert_eq!(db.book_for_local_content(post_upload).unwrap().unwrap(), book);
        db.set_asset_storage_policy(true, true).unwrap();
        let queued = db.book_upload_snapshot(&book).unwrap().intent.unwrap();
        assert_eq!(queued.byte_checksum, Some(pre_upload));
        assert_eq!(queued.size_bytes, 200);
    }

    #[test]
    fn accepted_upload_remains_canonical_when_local_export_won_the_race() {
        let (db, book) = library();
        let accepted = hash(b"original PDF");
        let newer = hash(b"local export while upload is in flight");
        db.record_local_annotation_export(book, ROOT_DIR_ID, newer, 4, 300).unwrap();
        db.confirm_uploaded_content_with_pdf(book, accepted, None, None).unwrap();
        assert_eq!(db.canonical_content_hash(book).unwrap(), Some(accepted));
        assert_eq!(db.local_content_hash(book, ROOT_DIR_ID).unwrap(), Some(newer));
        assert!(db.book_upload_snapshot(&book).unwrap().intent.is_none());
    }

    #[test]
    fn later_presence_confirmation_preserves_canonical_pdf_metadata_and_length() {
        let (db, book) = library();
        let checksum = hash(b"canonical annotated PDF");
        let pdf = PdfReaderMetadata { version: 2, book_id: book, pages: vec![book_model::PdfPageSize { width_points: 600.0, height_points: 800.0 }] };
        db.confirm_uploaded_content_with_pdf(book, checksum, Some(200), Some(pdf.clone())).unwrap();
        db.confirm_uploaded_content_with_pdf(book, checksum, None, None).unwrap();
        assert_eq!(db.pdf_metadata(&book).unwrap(), Some(pdf.clone()));
        db.record_local_annotation_export(book, ROOT_DIR_ID, hash(b"new local PDF"), 5, 300).unwrap();
        assert_eq!(db.local_pdf_metadata(&book, "/Book.pdf").unwrap(), None);
        assert_eq!(db.pdf_metadata(&book).unwrap(), Some(pdf));
        let size: Option<i64> = db.connection.query_row("SELECT size_bytes FROM book_content WHERE book_id=?1", [book], |row| row.get(0)).unwrap();
        assert_eq!(size, Some(200));
        assert!(db.confirm_uploaded_content_with_pdf(book, checksum, Some(300), None).is_ok());
        // The already confirmed canonical length wins over local observations.
        let size: Option<i64> = db.connection.query_row("SELECT size_bytes FROM book_content WHERE book_id=?1", [book], |row| row.get(0)).unwrap();
        assert_eq!(size, Some(200));
    }

    #[test]
    fn recovered_pdf_provenance_constrains_upload_without_freezing_unverified_bytes() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let book = BookId::from_initial_content(hash(b"initial PDF"));
        let original = hash(b"original server revision");
        let edited = hash(b"edited local PDF");
        let source = PdfSourceIdentity { book_id: book, canonical_hash: Some(original) };
        assert_eq!(db.resolve_scanned_content(edited, Some(source)).unwrap(), book);
        db.register_book(
            crate::BookRegistration {
                source_identity: Some(source),
                content: library_model::ObservedBookContent::File(edited),
                parent_id: ROOT_DIR_ID,
                format: BookFormat::Pdf,
                book_id: book,
                size_bytes: 400,
                metadata: Some(
                    crate::prepare_book_addition(
                        &book,
                        BookFormat::Pdf,
                        book_inspection_contract::InspectedBook { metadata: book_model::BookRecord { metadata: Default::default(), description: String::new() }, pdf: None, audiobook: None, toc: vec![] },
                    )
                    .unwrap(),
                ),
                published: library_model::PublishedStagedBook { physical_size_bytes: None, name: "Book.pdf".into(), relative_path: "/Book.pdf".into(), published: true, fingerprint: Some(1) },
            },
            false,
            None,
        )
        .unwrap();
        assert_eq!(db.canonical_content_hash(book).unwrap(), None);
        assert_eq!(db.local_content_hash(book, ROOT_DIR_ID).unwrap(), Some(edited));
        assert_eq!(db.book_upload_snapshot(&book).unwrap().intent.unwrap().byte_checksum, Some(original));
        db.record_local_annotation_export(book, ROOT_DIR_ID, hash(b"newer export"), 6, 500).unwrap();
        assert_eq!(db.book_upload_snapshot(&book).unwrap().intent.unwrap().byte_checksum, Some(original));
        db.set_asset_storage_policy(true, true).unwrap();
        assert_eq!(db.book_upload_snapshot(&book).unwrap().intent.unwrap().byte_checksum, Some(original));
        // A marker is not authoritative. Verified server state can replace a
        // stale hint, after which the confirmed checksum cannot change.
        let verified = hash(b"verified canonical revision");
        db.confirm_uploaded_content_with_pdf(book, verified, Some(200), None).unwrap();
        assert_eq!(db.canonical_content_hash(book).unwrap(), Some(verified));
        assert_eq!(expected_hash(&db.connection, book).unwrap(), Some(verified));
        assert!(db.confirm_uploaded_content_with_pdf(book, original, None, None).is_err());
    }

    #[test]
    fn ambiguous_aliases_and_conflicting_markers_do_not_merge_books() {
        let (db, book) = library();
        let shared = hash(b"same bytes, two identities");
        record_alias(&db.connection, book, shared).unwrap();
        let other = BookId::from_initial_content(blake3::hash(b"separate book").into());
        db.connection.execute("INSERT INTO book(content_hash) VALUES(?1)", [other]).unwrap();
        record_alias(&db.connection, other, shared).unwrap();
        assert_eq!(db.book_for_local_content(shared).unwrap(), None);
        let canonical = hash(b"original PDF");
        db.confirm_uploaded_content_with_pdf(book, canonical, Some(100), None).unwrap();
        let source = PdfSourceIdentity { book_id: book, canonical_hash: Some(hash(b"wrong source")) };
        let modified = hash(b"a different PDF");
        assert_eq!(db.resolve_scanned_content(modified, Some(source)).unwrap(), BookId::from_initial_content(modified));
        let source = PdfSourceIdentity { canonical_hash: Some(canonical), ..source };
        assert_eq!(db.resolve_scanned_content(modified, Some(source)).unwrap(), book);
    }
}

//! Local content identity, publication leases, and commit preparation.

use crate::LibraryError;
use crate::ingestion::LibraryResources;
use crate::ingestion::import::{ValidatedImport, validate_import_destination};
use book_inspection::{InspectedBook, PdfSourceIdentity};
use book_model::{BookFormat, BookRecord};
use content_address::{BookId, ContentHash};
use cpu_contract::{HashAudiobookContent, as_cpu_reader, submit_book};
use library_database::{ContributorNameMatcher, ImportCommit, catalog};
use library_files::asset_store::{BookLease, StagedBook};

impl LibraryResources {
    pub(crate) async fn staged_audiobook_content(&self, staged: &StagedBook) -> Result<ContentHash, LibraryError> {
        #[cfg(not(target_arch = "wasm32"))]
        let reader = staged.open_reader()?;
        #[cfg(target_arch = "wasm32")]
        let reader = staged.open_reader().await?;
        submit_book(&*self.cpu, HashAudiobookContent {}, as_cpu_reader(reader)).await.map_err(LibraryError::from)
    }

    /// Hold local bytes through publication and the durable metadata commit.
    /// Cloud admission belongs to the upload worker, after this commit.
    pub(crate) async fn lease_import_book(&self, book: BookId) -> Result<BookLease, LibraryError> {
        self.storage.lease_book(&book).await.map_err(|error| LibraryError::from(error))
    }

    /// Keep the content lease through the caller's commit. Published bytes remain
    /// discoverable by scanning if preparing or committing the metadata fails.
    pub(crate) async fn prepare_staged_import(
        &self, import: ValidatedImport, staged: StagedBook, book_id: BookId, inspection: Option<InspectedBook>, source_identity: Option<PdfSourceIdentity>, audiobook_content_hash: Option<ContentHash>,
    ) -> Result<(BookLease, ImportCommit), LibraryError> {
        let byte_checksum = staged.byte_checksum();
        let size_bytes = staged.size_bytes();
        let staged = staged.with_identity(&self.storage, book_id).await?;
        let lease = self.lease_import_book(book_id).await?;
        // Inspection may overlap a delete/move. Recheck before publication.
        validate_import_destination(&self.database, &import.parent_id).await?;
        let parent = import.parent_id;
        let name = self.database.run(move |database| database.transfer_destination_name(&book_id, &parent)).await?.unwrap_or_else(|| import.file_name.clone());
        let published = crate::placement::publish_import(&self.storage, &self.database, parent, &name, staged, import.format == BookFormat::Mp3Folder).await?;
        let request_thumbnail = !self.storage.thumbnail_set_exists(&book_id).await?;
        // Reconciliation already detects moved paths. Mark missing files so
        // their existing placements can be rebuilt from this imported copy.
        #[cfg(not(target_arch = "wasm32"))]
        let restore_paths = {
            let paths = self.database.run(move |database| database.book_paths(&book_id)).await?;
            paths.into_iter().filter(|path| !self.storage.placement_file_exists(path)).map(|path| path.to_string()).collect()
        };
        #[cfg(target_arch = "wasm32")]
        let restore_paths = Vec::new();
        let commit = ImportCommit {
            source_identity: source_identity.filter(|_| audiobook_content_hash.is_none()),
            byte_checksum: Some(byte_checksum),
            audiobook_content_hash,
            parent_id: import.parent_id,
            format: import.format,
            book_id,
            size_bytes,
            inspection_version: book_inspection::inspection_version(import.format),
            inspection,
            published,
            request_thumbnail,
            restore_paths,
        };
        Ok((lease, commit))
    }

    /// Commit prepared metadata, then announce its success.
    pub(crate) async fn commit_import(&self, commit: ImportCommit, catalog_record: Option<BookRecord>) -> Result<bool, LibraryError> {
        let created = self
            .database
            .run(move |database| {
                let catalog_record = match commit.byte_checksum {
                    Some(checksum) => catalog::import_record(checksum, commit.format)?,
                    None => None,
                }
                .or(catalog_record);
                database.commit_import(commit, Some(ContributorNameMatcher::Normalized), catalog_record)
            })
            .await?;
        self.events.contents_changed();
        Ok(created)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use crate::ingestion::{LibraryResources, reader_import::test_importer};
    use book_model::BookFormat;
    use library_model::ROOT_DIR_ID;
    use std::fs::{self, File};

    const EPUB: &[u8] = include_bytes!("../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub");

    #[tokio::test]
    async fn stored_dropped_transferred_and_moved_books_share_identity_and_metadata() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("book.epub");
        fs::write(&path, EPUB).unwrap();
        let mut importer = test_importer(root.path()).await;

        let identity = importer.import_stored_book(ROOT_DIR_ID, "book.epub".into(), path.clone()).await.unwrap().book_id;
        let original = importer.database.run(move |database| database.local_book_metadata(identity).map(|metadata| metadata.state)).await.unwrap();

        let failures = importer.import_paths(ROOT_DIR_ID, vec![path.clone()], false).await.unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert!(path.exists(), "copying must preserve the source");
        let transferred = importer.import_transferred_book(ROOT_DIR_ID, "book.epub".into(), Box::new(File::open(&path).unwrap()), fs::metadata(&path).unwrap().len(), original.clone()).await.unwrap();
        assert_eq!(transferred.book_id, identity);
        assert!(!transferred.created);
        let moved = importer.move_book_from_path(ROOT_DIR_ID, &path).await.unwrap();
        assert_eq!(moved.book_id, identity);
        assert!(!moved.created);
        assert!(!path.exists());

        assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 1);
        let paths = importer.database.run(move |database| database.book_paths(&identity)).await.unwrap();
        assert!(importer.storage.book_exists(&identity, &paths).await.unwrap());
        let current = importer.database.run(move |database| database.local_book_metadata(identity).map(|metadata| metadata.state)).await.unwrap();
        assert_eq!(current.addition.record.title, original.addition.record.title);
        assert_eq!(current.byte_checksum, original.byte_checksum);
        assert!(
            importer
                .database
                .run({
                    let inspection_version = book_inspection::inspection_version(BookFormat::Epub);
                    move |database| database.has_import_inspection(&identity, BookFormat::Epub, inspection_version)
                })
                .await
                .unwrap()
        );
    }
}

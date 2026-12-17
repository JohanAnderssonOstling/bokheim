//! Reader data and audiobook identity used when a book is registered.

use crate::LibraryError;
use crate::ingestion::LibraryResources;
use book_model::BookTocEntry;
use content_address::{BookId, ContentHash};
use cpu_contract::{HashAudiobookContent, as_cpu_reader, submit_book};
use library_database::transfer::ReaderImportState;
use library_files::asset_store::StagedBook;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

pub(crate) type ReaderStatePreparation = Box<dyn FnOnce(BookId, &Path, &[BookTocEntry], &mut Vec<String>) -> ReaderImportState + Send>;

pub(crate) fn prepare_reader_state(book_id: BookId, navigation: &[BookTocEntry], reader: Option<(PathBuf, ReaderStatePreparation)>) -> (Option<ReaderImportState>, Vec<String>) {
    let mut warnings = Vec::new();
    let reader = reader.and_then(|(path, convert)| match catch_unwind(AssertUnwindSafe(|| convert(book_id, &path, navigation, &mut warnings))) {
        Ok(reader) => Some(reader),
        Err(_) => {
            warnings.push("Book imported; reader state could not be applied: reader conversion panicked".into());
            None
        }
    });
    (reader, warnings)
}

impl LibraryResources {
    pub(crate) async fn staged_audiobook_content(&self, staged: &StagedBook) -> Result<ContentHash, LibraryError> {
        #[cfg(not(target_arch = "wasm32"))]
        let reader = staged.open_reader()?;
        #[cfg(target_arch = "wasm32")]
        let reader = staged.open_reader().await?;
        submit_book(&*self.cpu, HashAudiobookContent {}, as_cpu_reader(reader)).await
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
        let moved = importer.place_import_book(ROOT_DIR_ID, path.file_name().unwrap().to_string_lossy().into_owned(), path.clone(), true, None).await.unwrap();
        assert_eq!(moved.book_id, identity);

        assert!(!path.exists());

        assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 1);
        let paths = importer.database.run(move |database| database.book_paths(&identity)).await.unwrap();
        assert!(importer.storage.book_exists(&paths).await.unwrap());
        let current = importer.database.run(move |database| database.local_book_metadata(identity).map(|metadata| metadata.state)).await.unwrap();
        assert_eq!(current.addition.record.title, original.addition.record.title);
        assert_eq!(current.byte_checksum, original.byte_checksum);
        assert!(importer.database.run({ move |database| database.has_book_metadata(&identity, BookFormat::Epub) }).await.unwrap());
    }
}

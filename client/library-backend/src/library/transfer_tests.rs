//! Integration coverage across two independent libraries and asset stores.
use crate::placement::FileScope;
use super::concurrency_tests::fixture;
use super::*;
use crate::DirId;
use crate::LibraryClient;
use crate::client::TransferSelection;
use crate::library::LibraryResources;
use book_model::{Annotation, AnnotationAnchor, AnnotationStyle, BookLocation, EpubCfi};
use content_address::BookId;
use library_model::{LibraryId, ROOT_DIR_ID};
use std::sync::Arc;

const EPUB: &[u8] = include_bytes!("../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub");
const OTHER_EPUB: &[u8] = include_bytes!("../../crates/book-inspection/tests/fixtures/malformed-language.epub");

async fn seed(session: &LibraryResources, parent: DirId, name: &str, bytes: &[u8]) -> BookId {
    let input = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(input.path(), bytes).unwrap();
    session.import_stored_book(parent, name.into(), input.path().into()).await.unwrap().book_id
}
fn selection(folders: Vec<DirId>, books: Vec<BookId>, source: Option<DirId>) -> TransferSelection {
    TransferSelection { folders, books, source }
}
fn clients(source: &LibraryHandle, destination: &LibraryHandle) -> (LibraryClient, LibraryClient) {
    (LibraryClient::new(source.clone(), Arc::new(())), LibraryClient::new(destination.clone(), Arc::new(())))
}

#[tokio::test]
async fn cross_library_copy_preserves_nested_empty_folders_bytes_and_reader_state() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (source_service, source) = fixture(first.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let (destination_service, destination) = fixture(second.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let src = source_service.clone();
    let dst = destination_service.clone();
    let shelf = source.create_directory(ROOT_DIR_ID, "Shelf".into()).await.unwrap();
    let nested = source.create_directory(shelf, "Nested".into()).await.unwrap();
    source.create_directory(nested, "Empty".into()).await.unwrap();
    let hash = seed(&src, nested, "Novel.epub", EPUB).await;
    source.copy_book_to_directory(hash, Some(nested), shelf).await.unwrap();
    let owned_position = BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap());
    let owned_progress = Some(42.0);
    let owned_entry = None;
    src.database.run(move |database| database.update_reading_position(&hash, &owned_position, owned_progress, owned_entry.as_ref())).await.unwrap();
    let note = Annotation {
        kind: book_model::AnnotationKind::Passage,
        source: book_model::AnnotationSource::User,
        recurrence: None,
        id: "transfer-note".into(),
        book_id: hash,
        anchor: AnnotationAnchor::epub_cfi("epubcfi(/6/2)"),
        exact_text: "Text".into(),
        style: AnnotationStyle::Underline,
        color: 0xffffff,
        note: "Remember".into(),
        created_at: 7,
        toc_ordinal: None,
        progress: Some(book_model::ReadProgress::new(42.0).unwrap()),
        modified_at: 9,
        deleted: false,
    };
    let owned_value = note.clone();
    src.database.run(move |database| database.upsert_annotation(&owned_value)).await.unwrap();
    let original = src.database.run(move |database| database.local_book_metadata(hash).map(|metadata| metadata.state)).await.unwrap();
    let (from, to) = clients(&source, &destination);
    let exercise = async {
        // Selecting both an ancestor and child copies the tree only once.
        let outcome = to.transfer_from(&from, selection(vec![shelf, nested], vec![], None), ROOT_DIR_ID, false).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert_eq!(outcome.created_folders.len(), 1);
        let folders = dst.database.run(move |database| database.folder_destinations()).await.unwrap();
        assert_eq!(folders.len(), 4);
        assert!(folders.iter().any(|folder| folder.label == "Empty"));
        let owned_checksum = blake3::hash(EPUB).into();
        let destination_hash = dst.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        let expected = original;
        let transferred = dst.database.run(move |database| database.local_book_metadata(destination_hash).map(|metadata| metadata.state)).await.unwrap();
        assert_eq!(transferred.addition, expected.addition);
        assert_eq!(transferred.reading, expected.reading);
        assert_eq!(transferred.annotations, expected.annotations);
        let owned_selection = selection(outcome.created_folders.clone(), vec![], None);
        let copied = dst.database.run(move |database| database.transfer_plan(owned_selection)).await.unwrap();
        assert_eq!(copied.books.len(), 2, "repeated placements must survive");
        for path in dst.database.run(move |database| database.book_paths(&destination_hash)).await.unwrap() {
            assert_eq!(std::fs::read(second.path().join(path.as_str().trim_start_matches('/'))).unwrap(), EPUB);
        }
        assert!(src.database.run(move |database| database.is_live_destination(&shelf)).await.unwrap());
        source.shutdown();
        destination.shutdown();
    };
    exercise.await;
}

#[tokio::test]
async fn cross_library_failed_copy_preserves_the_entire_source_selection_and_reports_partial_destination_changes() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (source_service, source) = fixture(first.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let (destination_service, destination) = fixture(second.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let src = source_service.clone();
    let dst = destination_service.clone();
    let good = seed(&src, ROOT_DIR_ID, "Good.epub", EPUB).await;
    let broken = seed(&src, ROOT_DIR_ID, "Broken.epub", OTHER_EPUB).await;
    let path = src.database.run(move |database| database.book_paths(&broken)).await.unwrap()[0].clone();
    std::fs::write(first.path().join(path.as_str().trim_start_matches('/')), b"corrupt").unwrap();
    let (from, to) = clients(&source, &destination);
    let exercise = async {
        let outcome = to.transfer_from(&from, selection(vec![], vec![good, broken], Some(ROOT_DIR_ID)), ROOT_DIR_ID, true).await;
        assert!(outcome.error.is_some());
        let owned_checksum = blake3::hash(EPUB).into();
        let destination_hash = dst.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        assert_eq!(outcome.created_placements, vec![(destination_hash, ROOT_DIR_ID)]);
        assert!(outcome.removed_placements.is_empty());
        assert!(src.database.run(move |database| database.library_trash()).await.unwrap().books.is_empty());
        assert!(src
            .database
            .run({
                let selection = selection(vec![], vec![good, broken], Some(ROOT_DIR_ID));
                move |database| database.transfer_plan(selection)
            })
            .await
            .is_ok());
        assert_eq!(dst.database.run(move |database| database.book_count()).await.unwrap(), 1);
        source.shutdown();
        destination.shutdown();
    };
    exercise.await;
}

#[tokio::test]
async fn cross_library_move_rejects_a_source_tree_changed_during_copy() {
    let root = tempfile::tempdir().unwrap();
    let (service, _handle) = fixture(root.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let shelf = _handle.create_directory(ROOT_DIR_ID, "Shelf".into()).await.unwrap();
    seed(&service, shelf, "Novel.epub", EPUB).await;
    let owned_selection = selection(vec![shelf], vec![], None);
    let plan = service.database.run(move |database| database.transfer_plan(owned_selection)).await.unwrap();
    _handle.create_directory(shelf, "Added during copy".into()).await.unwrap();
    assert!(service
        .database
        .run({
            let plan = (*(&plan)).clone();
            move |database| database.remove_transferred_selection(&plan)
        })
        .await
        .is_err());
    assert!(service.database.run(move |database| database.is_live_destination(&shelf)).await.unwrap());
    assert!(service.database.run(move |database| database.library_trash()).await.unwrap().books.is_empty());
}

#[tokio::test]
async fn cross_library_move_to_existing_book_preserves_destination_state_and_other_source_placements() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (source_service, source) = fixture(first.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let (destination_service, destination) = fixture(second.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let src = source_service.clone();
    let dst = destination_service.clone();
    let hash = seed(&src, ROOT_DIR_ID, "Novel.epub", EPUB).await;
    let destination_hash = seed(&dst, ROOT_DIR_ID, "Existing.epub", EPUB).await;
    let retained = source.create_directory(ROOT_DIR_ID, "Retained".into()).await.unwrap();
    source.copy_book_to_directory(hash, Some(ROOT_DIR_ID), retained).await.unwrap();
    let owned_position = BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap());
    let owned_progress = Some(20.0);
    let owned_entry = None;
    src.database.run(move |database| database.update_reading_position(&hash, &owned_position, owned_progress, owned_entry.as_ref())).await.unwrap();
    let owned_position = BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap());
    let owned_progress = Some(60.0);
    let owned_entry = None;
    dst.database.run(move |database| database.update_reading_position(&destination_hash, &owned_position, owned_progress, owned_entry.as_ref())).await.unwrap();
    let original = dst.database.run(move |database| database.local_book_metadata(destination_hash).map(|metadata| metadata.state)).await.unwrap();
    let (from, to) = clients(&source, &destination);
    let exercise = async {
        let outcome = to.transfer_from(&from, selection(vec![], vec![hash], None), ROOT_DIR_ID, true).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(outcome.created_placements.is_empty(), "existing destination placement is excluded from undo");
        assert_eq!(outcome.removed_placements, vec![(hash, ROOT_DIR_ID)]);
        let after = dst.database.run(move |database| database.local_book_metadata(destination_hash).map(|metadata| metadata.state)).await.unwrap();
        assert_eq!(after.addition, original.addition);
        assert_eq!(after.reading, original.reading);
        assert!(second.path().join("Existing.epub").is_file());
        assert!(!second.path().join("Novel.epub").exists());
        assert!(src
            .database
            .run({
                let selection = selection(vec![], vec![hash], Some(retained));
                move |database| database.transfer_plan(selection)
            })
            .await
            .is_ok());
        assert!(src
            .database
            .run({
                let selection = selection(vec![], vec![hash], Some(ROOT_DIR_ID));
                move |database| database.transfer_plan(selection)
            })
            .await
            .is_err());
        assert!(src.database.run(move |database| database.library_trash()).await.unwrap().books.is_empty());
        source.shutdown();
        destination.shutdown();
    };
    exercise.await;
}

#[tokio::test]
async fn cross_library_import_rejects_wrong_bytes_before_publishing() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    // Dropping a library's last handle closes it, so keep both open.
    let (source_service, _source) = fixture(first.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let (destination_service, _destination) = fixture(second.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let hash = seed(&source_service, ROOT_DIR_ID, "Novel.epub", EPUB).await;
    let state = source_service.database.run(move |database| database.local_book_metadata(hash).map(|metadata| metadata.state)).await.unwrap();
    let result = destination_service.import_transferred_book(ROOT_DIR_ID, "Novel.epub".into(), Box::new(std::io::Cursor::new(b"bad bytes".to_vec())), b"bad bytes".len() as u64, state).await;
    assert!(result.unwrap_err().to_string().contains("verification"));
    assert!(destination_service.database.run(move |database| database.book_paths(&hash)).await.unwrap().is_empty());
    assert!(!second.path().join("Novel.epub").exists());
    assert!(!source_service.database.run(move |database| database.book_paths(&hash)).await.unwrap().is_empty());
}

#[tokio::test]
async fn cross_library_folder_move_uses_fresh_ids_resolves_name_collisions_and_restores_source_on_undo() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (source_service, source) = fixture(first.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let (destination_service, destination) = fixture(second.path(), "http://127.0.0.1:1".parse().unwrap()).await;
    let src = source_service.clone();
    let dst = destination_service.clone();
    let shelf = source.create_directory(ROOT_DIR_ID, "Shelf".into()).await.unwrap();
    let hash = seed(&src, shelf, "Novel.epub", EPUB).await;
    let existing = destination.create_directory(ROOT_DIR_ID, "Shelf".into()).await.unwrap();
    let (from, to) = clients(&source, &destination);
    let exercise = async {
        let outcome = to.transfer_from(&from, selection(vec![shelf], vec![], None), ROOT_DIR_ID, true).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert_eq!(outcome.removed_folders, vec![(shelf, Some(ROOT_DIR_ID))]);
        let copy = outcome.created_folders[0];
        assert_ne!(copy, shelf);
        assert_ne!(copy, existing);
        assert!(!src.database.run(move |database| database.is_live_destination(&shelf)).await.unwrap());
        assert_eq!(src.database.run(move |database| database.library_trash()).await.unwrap().books.len(), 1);
        let folders = dst.database.run(move |database| database.folder_destinations()).await.unwrap();
        assert_ne!(folders.iter().find(|folder| folder.id == copy).unwrap().label, folders.iter().find(|folder| folder.id == existing).unwrap().label);
        assert!(dst.database.run(move |database| database.is_live_destination(&existing)).await.unwrap());
        src.finish_file_changes(FileScope::All).await.unwrap();
        from.restore_directory(shelf, Some(ROOT_DIR_ID)).await.unwrap();
        to.move_directory_to_trash(copy).await.unwrap();
        src.finish_file_changes(FileScope::All).await.unwrap();
        assert!(src.database.run(move |database| database.is_live_destination(&shelf)).await.unwrap());
        assert!(dst.database.run(move |database| database.is_live_destination(&existing)).await.unwrap());
        assert!(!dst.database.run(move |database| database.is_live_destination(&copy)).await.unwrap());
        let path = src.database.run(move |database| database.book_paths(&hash)).await.unwrap()[0].clone();
        assert_eq!(std::fs::read(first.path().join(path.as_str().trim_start_matches('/'))).unwrap(), EPUB);
        source.shutdown();
        destination.shutdown();
    };
    exercise.await;
}

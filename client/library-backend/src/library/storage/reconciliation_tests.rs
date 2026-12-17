//! Existing placement and recovery regressions.
use crate::database::LibraryDatabase;
use crate::library::LibraryHandle;
use crate::placement::FileScope;
use book_inspection::InspectedBook;
use book_model::{BookDetails, BookFormat, BookRecord};
use content_address::BookId;
use library_database::{BookRegistration, Database};
use library_files::AssetStore;
use library_model::DirId;
use library_model::{PublishedStagedBook, ROOT_DIR_ID};
use library_services::events::LibraryEvents;
use std::fs;
use tempfile::TempDir;

const BYTES: &[u8] = b"verified local book bytes";

async fn fixture() -> (TempDir, LibraryDatabase, AssetStore, LibraryHandle, BookId, DirId) {
    let root = TempDir::new().unwrap();
    let resources = crate::ingestion::reader_import::test_importer(root.path()).await;
    let database = resources.database.clone();
    let placement = resources.storage.clone();
    let library = LibraryHandle::from_resources(resources);
    let folder = library.create_directory(ROOT_DIR_ID, "Shelf".into()).await.unwrap();
    let hash = BookId::from_bytes(*blake3::hash(BYTES).as_bytes());
    fs::write(root.path().join("book.epub"), BYTES).unwrap();
    let owned_import = BookRegistration {
        source_identity: None,
        content: library_model::ObservedBookContent::File(content_address::ContentHash::try_from(hash.as_bytes()).unwrap()),
        parent_id: ROOT_DIR_ID,
        format: BookFormat::Epub,
        book_id: hash,
        size_bytes: BYTES.len() as u64,
        metadata: Some(
            library_database::prepare_book_addition(
                &hash,
                BookFormat::Epub,
                InspectedBook { pdf: None, audiobook: None, metadata: BookRecord { metadata: BookDetails { title: "Book".into(), ..Default::default() }, description: String::new() }, toc: vec![] },
            )
            .unwrap(),
        ),
        published: PublishedStagedBook {
            physical_size_bytes: None,
            name: "book.epub".into(),
            relative_path: "/book.epub".into(),
            published: true,
            fingerprint: Some(library_files::filesystem::fingerprint(&root.path().join("book.epub")).unwrap()),
        },
    };
    database.run(move |database| database.register_book(owned_import, false, None)).await.unwrap();
    (root, database, placement, library, hash, folder)
}

#[tokio::test]
async fn copy_publishes_verified_bytes_before_reporting_a_new_placement() {
    let (root, database, placement, library, book, destination) = fixture().await;
    assert!(library.copy_book_to_directory(book, Some(ROOT_DIR_ID), destination).await.unwrap());
    assert_eq!(fs::read(root.path().join("Shelf/book.epub")).unwrap(), BYTES);
    assert_eq!(fs::read(root.path().join("book.epub")).unwrap(), BYTES);
    assert!(database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
    assert!(!library.copy_book_to_directory(book, Some(ROOT_DIR_ID), destination).await.unwrap());
}

#[tokio::test]
async fn move_reconciles_files_and_preserves_existing_destinations_for_undo() {
    let (root, database, placement, library, book, destination) = fixture().await;
    assert!(library.move_book_placement(book, ROOT_DIR_ID, destination).await.unwrap());
    assert!(!root.path().join("book.epub").exists());
    assert_eq!(fs::read(root.path().join("Shelf/book.epub")).unwrap(), BYTES);
    assert!(database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert!(library.copy_book_to_directory(book, Some(destination), ROOT_DIR_ID).await.unwrap());
    assert!(!library.move_book_placement(book, ROOT_DIR_ID, destination).await.unwrap());
    assert_eq!(fs::read(root.path().join("Shelf/book.epub")).unwrap(), BYTES);
}

#[tokio::test]
async fn undo_of_a_move_restores_bytes_before_restoring_the_source_placement() {
    let (root, database, placement, library, book, destination) = fixture().await;
    library.move_book_placement(book, ROOT_DIR_ID, destination).await.unwrap();
    assert!(!root.path().join("book.epub").exists());
    library.restore_book_placement(book, ROOT_DIR_ID).await.unwrap();
    database.run(move |database| database.remove_book_placement(&book, &destination)).await.unwrap();
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert_eq!(fs::read(root.path().join("book.epub")).unwrap(), BYTES);
    assert!(database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
    assert!(database.run(move |database| database.book_paths(&book)).await.unwrap().iter().any(|path| path.as_str() == "/book.epub"));
}

#[tokio::test]
async fn copied_tree_includes_nested_books_and_empty_directories() {
    let (root, database, placement, library, book, shelf) = fixture().await;
    let nested = library.create_directory(shelf, "Nested".into()).await.unwrap();
    library.create_directory(nested, "Empty".into()).await.unwrap();
    library.copy_book_to_directory(book, Some(ROOT_DIR_ID), nested).await.unwrap();
    let copy = library.copy_directory(shelf, ROOT_DIR_ID).await.unwrap();
    let path = database.run(move |database| database.native_directory_snapshot(&copy)).await.unwrap().unwrap().relative_path;
    let directory = root.path().join(path.trim_start_matches('/'));
    assert_eq!(fs::read(directory.join("Nested/book.epub")).unwrap(), BYTES);
    assert!(directory.join("Nested/Empty").is_dir());
    assert_eq!(fs::read_to_string(directory.join(".biblos_uuid")).unwrap(), copy.to_string());
    assert!(database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
}

#[tokio::test]
async fn folder_rename_moves_unmanaged_contents_with_its_projection() {
    let (root, database, placement, library, book, shelf) = fixture().await;
    library.copy_book_to_directory(book, Some(ROOT_DIR_ID), shelf).await.unwrap();
    fs::write(root.path().join("Shelf/notes.txt"), b"keep me").unwrap();
    assert_eq!(library.rename_directory(shelf, "Renamed".into()).await.unwrap(), "Renamed");
    assert!(!root.path().join("Shelf").exists());
    assert_eq!(fs::read(root.path().join("Renamed/book.epub")).unwrap(), BYTES);
    assert_eq!(fs::read(root.path().join("Renamed/notes.txt")).unwrap(), b"keep me");
    assert!(database.run(move |database| database.book_paths(&book)).await.unwrap().iter().any(|path| path.as_str() == "/Renamed/book.epub"));
}

#[tokio::test]
async fn directory_replay_moves_nested_contents_and_acknowledges_pending_work() {
    let (root, database, placement, library, book, shelf) = fixture().await;
    let nested = library.create_directory(shelf, "Nested".into()).await.unwrap();
    library.copy_book_to_directory(book, Some(ROOT_DIR_ID), nested).await.unwrap();
    fs::write(root.path().join("Shelf/Nested/notes.txt"), b"keep me").unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Renamed")).map(str::to_owned);
    database.run(move |database| database.move_directory(&shelf, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    assert!(!database.run(move |database| database.native_directory_changes()).await.unwrap().is_empty());

    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();

    assert!(!root.path().join("Shelf").exists());
    assert_eq!(fs::read(root.path().join("Renamed/Nested/book.epub")).unwrap(), BYTES);
    assert_eq!(fs::read(root.path().join("Renamed/Nested/notes.txt")).unwrap(), b"keep me");
    assert_eq!(fs::read_to_string(root.path().join("Renamed/Nested/.biblos_uuid")).unwrap(), nested.to_string());
    assert!(database.run(move |database| database.native_directory_changes()).await.unwrap().is_empty());
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert_eq!(fs::read(root.path().join("Renamed/Nested/book.epub")).unwrap(), BYTES);
}

#[tokio::test]
async fn restoring_recovers_a_staged_directory_hidden_before_its_location_was_saved() {
    let (root, database, placement, library, _, shelf) = fixture().await;
    fs::write(root.path().join("Shelf/notes.txt"), b"keep me").unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Renamed")).map(str::to_owned);
    database.run(move |database| database.move_directory(&shelf, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    let staged = (&placement).stage_directory(shelf, "/Shelf", Some("/Renamed")).unwrap().unwrap();
    // Simulate interruption before recording the staged location, then a
    // synchronized deletion that removes this folder's live ancestry.
    database.run(move |database| database.trash_directory(&shelf)).await.unwrap();
    assert!(database.run(move |database| database.native_directory_snapshot(&shelf)).await.unwrap().is_none());
    assert_eq!(database.run(move |database| database.native_directory_projected_path(&shelf)).await.unwrap().as_deref(), Some("/Shelf"));

    for _ in 0..2 {
        crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
        assert_eq!(database.run(move |database| database.native_directory_projected_path(&shelf)).await.unwrap().as_deref(), Some("/Shelf"));
        assert_eq!(fs::read(root.path().join(staged.trim_start_matches('/')).join("notes.txt")).unwrap(), b"keep me");
        assert!(!root.path().join("Shelf").exists());
        assert!(!root.path().join("Renamed").exists());
        assert!(database.run(move |database| database.native_directory_changes()).await.unwrap().is_empty());
    }
    library.restore_directory(shelf, Some(ROOT_DIR_ID)).await.unwrap();
    let restored = database.run(move |database| database.native_directory_path(shelf)).await.unwrap().unwrap();
    assert_eq!(fs::read(root.path().join(restored.trim_start_matches('/')).join("notes.txt")).unwrap(), b"keep me");
    assert!(!root.path().join(staged.trim_start_matches('/')).exists());
}

#[tokio::test]
async fn preparing_directory_leaves_an_unrelated_broken_move_pending() {
    let (root, database, placement, library, _, shelf) = fixture().await;
    let unrelated = library.create_directory(ROOT_DIR_ID, "Unrelated".into()).await.unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Moved")).map(str::to_owned);
    database.run(move |database| database.move_directory(&unrelated, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    fs::write(root.path().join("Unrelated/.biblos_uuid"), b"foreign identity").unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Renamed")).map(str::to_owned);
    database.run(move |database| database.move_directory(&shelf, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();

    crate::placement::finish_file_changes(&(&placement), &database, FileScope::Directories(vec![shelf])).await.1.unwrap();

    assert!(root.path().join("Renamed").is_dir());
    assert!(!root.path().join("Shelf").exists());
    assert!(root.path().join("Unrelated").is_dir());
    assert!(!root.path().join("Moved").exists());
    let work = database.run(move |database| database.native_directory_changes()).await.unwrap();
    assert!(work.iter().any(|id| *id == unrelated));
    assert!(!work.iter().any(|id| *id == shelf));
    assert!(crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.is_err());
    assert!(!database.run(move |database| database.native_directory_changes()).await.unwrap().is_empty());

    fs::write(root.path().join("Unrelated/.biblos_uuid"), unrelated.to_string()).unwrap();
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert!(root.path().join("Moved").is_dir());
    assert!(!root.path().join("Unrelated").exists());
    assert!(database.run(move |database| database.native_directory_changes()).await.unwrap().is_empty());
}

#[tokio::test]
async fn preparing_nested_directory_replays_transitively_connected_moves() {
    let (root, database, placement, library, _, shelf) = fixture().await;
    let nested = library.create_directory(shelf, "Nested".into()).await.unwrap();
    let second = library.create_directory(ROOT_DIR_ID, "Second".into()).await.unwrap();
    let third = library.create_directory(ROOT_DIR_ID, "Third".into()).await.unwrap();
    let unrelated = library.create_directory(ROOT_DIR_ID, "ShelfExtra".into()).await.unwrap();
    for (path, contents) in [("Shelf/Nested/notes.txt", "nested"), ("Second/notes.txt", "second"), ("Third/notes.txt", "third")] {
        fs::write(root.path().join(path), contents).unwrap();
    }
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Fourth")).map(str::to_owned);
    database.run(move |database| database.move_directory(&third, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Third")).map(str::to_owned);
    database.run(move |database| database.move_directory(&second, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Second")).map(str::to_owned);
    database.run(move |database| database.move_directory(&shelf, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    let owned_requested_parent = None;
    let owned_requested_name = (Some("Isolated")).map(str::to_owned);
    database.run(move |database| database.move_directory(&unrelated, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
    fs::write(root.path().join("ShelfExtra/.biblos_uuid"), b"foreign identity").unwrap();

    crate::placement::finish_file_changes(&(&placement), &database, FileScope::Directories(vec![nested])).await.1.unwrap();

    for (path, contents) in [("Second/Nested/notes.txt", "nested"), ("Third/notes.txt", "second"), ("Fourth/notes.txt", "third")] {
        assert_eq!(fs::read_to_string(root.path().join(path)).unwrap(), contents);
    }
    for (path, id) in [("Second", shelf), ("Second/Nested", nested), ("Third", second), ("Fourth", third)] {
        assert_eq!(fs::read_to_string(root.path().join(path).join(".biblos_uuid")).unwrap(), id.to_string());
    }
    assert!(!root.path().join("Shelf").exists());
    assert!(root.path().join("ShelfExtra").is_dir());
    assert!(!root.path().join("Isolated").exists());
    let work = database.run(move |database| database.native_directory_changes()).await.unwrap();
    assert!(work.iter().any(|id| *id == unrelated));
    assert!(work.iter().all(|id| ![shelf, nested, second, third].contains(id)));
}

#[tokio::test]
async fn copy_completes_an_existing_replay_job_before_committing_its_placement() {
    let (root, database, placement, library, book, destination) = fixture().await;
    let owned_source_id = (Some(&ROOT_DIR_ID)).cloned();
    database.run(move |database| database.copy_book_to_directory(&book, owned_source_id.as_ref(), &destination)).await.unwrap();
    crate::placement::finish_file_changes(&placement, &database, FileScope::Books(vec![book], Vec::new())).await.1.unwrap();
    database.run(move |database| database.remove_book_placement(&book, &destination)).await.unwrap();
    assert!(!database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
    assert!(library.copy_book_to_directory(book, Some(ROOT_DIR_ID), destination).await.unwrap());
    assert_eq!(fs::read(root.path().join("Shelf/book.epub")).unwrap(), BYTES);
    assert!(database.run(move |database| database.native_file_work(None)).await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn cross_device_move_stages_the_copy_and_retires_source_after_commit() {
    use std::os::unix::{
        fs::{symlink, MetadataExt},
        prelude::PermissionsExt,
    };
    let (root, database, placement, library, book, destination) = fixture().await;
    let other = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    if fs::metadata(root.path()).unwrap().dev() == fs::metadata(other.path()).unwrap().dev() {
        return; // This host does not provide two writable filesystems.
    }
    // A symlink models a mounted destination without requiring mount privileges.
    fs::rename(root.path().join("Shelf/.biblos_uuid"), other.path().join(".biblos_uuid")).unwrap_or_else(|_| {
        fs::copy(root.path().join("Shelf/.biblos_uuid"), other.path().join(".biblos_uuid")).unwrap();
        fs::remove_file(root.path().join("Shelf/.biblos_uuid")).unwrap();
    });
    fs::remove_dir(root.path().join("Shelf")).unwrap();
    symlink(other.path(), root.path().join("Shelf")).unwrap();
    assert!(library.move_book_placement(book, ROOT_DIR_ID, destination).await.unwrap());
    assert_eq!(fs::read(other.path().join("book.epub")).unwrap(), BYTES);
    assert!(!root.path().join("book.epub").exists(), "the source is retired before the move returns");
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert!(!root.path().join("book.epub").exists());
    // Permissions on the copy are ordinary file permissions, not a stored cache.
    assert_ne!(fs::metadata(other.path().join("book.epub")).unwrap().permissions().mode() & 0o400, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn failed_background_materialization_keeps_the_source_until_destination_is_verified() {
    use std::os::unix::fs::PermissionsExt;
    let (root, database, placement, library, book, destination) = fixture().await;
    // Existing queued work, including work received through sync, can
    // encounter a read-only destination after its logical change commits.
    database.run(move |database| database.move_book_placement(&book, &ROOT_DIR_ID, &destination)).await.unwrap();
    let folder = root.path().join("Shelf");
    let permissions = fs::metadata(&folder).unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let failed = crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1;
    fs::set_permissions(&folder, permissions).unwrap();
    assert!(failed.is_err());
    assert_eq!(fs::read(root.path().join("book.epub")).unwrap(), BYTES);
    assert!(!folder.join("book.epub").exists());
    crate::placement::finish_file_changes(&placement, &database, FileScope::All).await.1.unwrap();
    assert_eq!(fs::read(folder.join("book.epub")).unwrap(), BYTES);
    assert!(!root.path().join("book.epub").exists());
}

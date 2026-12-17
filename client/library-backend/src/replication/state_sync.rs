//! Owner-committed pages for the storage-independent sync engine.
use crate::database::LibraryDatabase;
use library_database::{Database, DatabaseError};
use sync_common::{PullStateResponse, ReplicaSeq};

pub(crate) async fn acknowledge(database: &LibraryDatabase, ids: &[ReplicaSeq]) -> Result<(), DatabaseError> {
    if !ids.is_empty() {
        let owned_ids = ids.to_vec();
        database.run(move |database| database.sync_acknowledge_mutations(&owned_ids)).await?;
    }
    Ok(())
}

/// Metadata and its cursor commit together. No transaction spans an await;
/// independently valid acknowledgements survive a failed pull.
pub(crate) async fn apply_response(database: &LibraryDatabase, ids: &[ReplicaSeq], page: PullStateResponse) -> Result<(), DatabaseError> {
    let owned_ids = ids.to_vec();
    let prepared = crate::executor::run_blocking(move || Database::prepare_sync_pull_response(&owned_ids, &page)).await;
    let result = match prepared {
        Ok(Ok(apply)) => database.run(apply).await,
        Ok(Err(error)) => Err(error),
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if !ids.is_empty() => {
            // The combined command rolled back. Commit only its acknowledgements
            // under a fresh transaction, then report the original pull error.
            acknowledge(database, ids).await?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use book_model::{BookLocation, ChapterReadStatus};
    use content_address::BookId;
    use library_model::{DirId, LibraryUpdate};
    use library_replica::{BookLifecycleState, LibraryStateEntry, ReadingPositionState, StatePublication};
    use std::cell::Cell;
    use sync_common::{Delivery, LibraryRevision, ReplicaId, SyncCursor};

    #[tokio::test]
    async fn pull_notifications_classify_accepted_changes_and_ignore_repeated_echoes() {
        let directory = tempfile::tempdir().unwrap();
        let database = LibraryDatabase::open(directory.path().join("pull-notifications.sqlite3")).await.unwrap();
        database.run(move |database| database.initialize_library()).await.unwrap();
        let first = BookId::from_bytes([1; 32]);
        let second = BookId::from_bytes([2; 32]);
        let sequence = Cell::new(0);
        let publication = |entry: LibraryStateEntry, time| {
            sequence.set(sequence.get() + 1);
            entry.publication(ReplicaId::from_u128(8), time, ReplicaSeq::new(sequence.get()).unwrap())
        };
        let page = |publications: &[StatePublication]| PullStateResponse {
            mutations: publications.iter().enumerate().map(|(index, publication)| Delivery { state: publication.clone().into_opaque().unwrap().state, revision: LibraryRevision::new(index as u64 + 1).unwrap() }).collect(),
            next_cursor: SyncCursor::default(),
            has_more: false,
        };
        let lifecycles = [first, second].map(|book_id| publication(LibraryStateEntry::BookLifecycle { book_id, value: BookLifecycleState::Present }, 1));
        apply_response(&database, &[], page(&lifecycles)).await.unwrap();

        let events = database.events.clone();
        let updates = events.subscribe();
        let next_update = || loop {
            match updates.try_recv() {
                Ok(LibraryUpdate::SyncStatusChanged) => continue,
                update => break update,
            }
        };
        assert_eq!(next_update().unwrap(), LibraryUpdate::BookFileActivity(library_model::BookFileActivity::Idle));
        let position = |book_id, time| publication(LibraryStateEntry::ReadingPosition { book_id, value: ReadingPositionState { location: BookLocation::Page(3), progress: book_model::ReadProgress::new(25.0).unwrap() } }, time);
        let progress = page(&[position(first, 10), publication(LibraryStateEntry::ChapterReadStatus { book_id: first, value: ChapterReadStatus::default() }, 10), position(second, 10)]);
        apply_response(&database, &[], progress.clone()).await.unwrap();
        assert!(next_update().is_err(), "position and chapter status must not refresh the library UI");

        apply_response(&database, &[], progress).await.unwrap();
        apply_response(&database, &[], page(&[position(first, 9)])).await.unwrap();
        apply_response(&database, &[], page(&[])).await.unwrap();
        assert!(next_update().is_err(), "repeated, stale, and empty pages must not refresh readers");

        let mixed = page(&[position(first, 11), publication(LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(9), name: "Remote shelf".into() }, 11)]);
        apply_response(&database, &[], mixed.clone()).await.unwrap();
        assert_eq!(next_update().unwrap(), LibraryUpdate::Contents);
        assert!(next_update().is_err(), "a contents notification already includes progress changes");

        apply_response(&database, &[], mixed).await.unwrap();
        assert!(next_update().is_err(), "repeated structural mutations must not refresh readers");
        let server_correction = page(&[publication(LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(9), name: "Old shelf name".into() }, 9)]);
        apply_response(&database, &[], server_correction).await.unwrap();
        assert_eq!(next_update().unwrap(), LibraryUpdate::Contents, "a server correction can reduce the timestamp");
        assert!(next_update().is_err());
    }
}

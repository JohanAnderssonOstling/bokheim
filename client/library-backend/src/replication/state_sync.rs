//! Owner-committed pages for the storage-independent sync engine.
use library_database::{DatabaseClient, DatabaseError};
use library_model::LibraryUpdate;
use sync_common::{PullStateResponse, ReplicaSeq};

use library_services::events::LibraryEvents;

pub(crate) async fn acknowledge(database: &DatabaseClient, events: &LibraryEvents, ids: &[ReplicaSeq]) -> Result<(), DatabaseError> {
    if !ids.is_empty() {
        let owned_ids = ids.to_vec();
        database.run(move |database| database.sync_acknowledge_mutations(&owned_ids)).await?;
        events.publish(LibraryUpdate::SyncStatusChanged);
    }
    Ok(())
}

/// One bounded exchange commits before notifying the owner. No transaction
/// spans an await; independently valid acknowledgements survive a failed pull.
pub(crate) async fn apply_response(database: &DatabaseClient, events: &LibraryEvents, ids: &[ReplicaSeq], page: PullStateResponse) -> Result<(), DatabaseError> {
    let owned_ids = ids.to_vec();
    match database.run(move |database| database.sync_commit_pull_response(&owned_ids, &page)).await {
        Ok(contents_changed) => {
            if contents_changed {
                events.contents_changed();
            }
            Ok(())
        }
        Err(error) if !ids.is_empty() => {
            // The combined command rolled back. Commit only its acknowledgements
            // under a fresh transaction, then report the original pull error.
            acknowledge(database, events, ids).await?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use book_model::{ChapterReadStatus, BookLocation};
    use content_address::BookId;
    use library_model::DirId;
    use library_replica::{BookLifecycleState, LibraryStateEntry, ReadingPositionState, StatePublication};
    use std::cell::Cell;
    use sync_common::{Delivery, LibraryRevision, ReplicaId, SyncCursor};

    #[tokio::test]
    async fn pull_notifications_classify_accepted_changes_and_ignore_stale_echoes() {
        let directory = tempfile::tempdir().unwrap();
        let database = DatabaseClient::open(directory.path().join("pull-notifications.sqlite3")).await.unwrap();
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
        apply_response(&database, &LibraryEvents::new(), &[], page(&lifecycles)).await.unwrap();

        let events = LibraryEvents::new();
        let updates = events.subscribe();
        assert_eq!(updates.try_recv().unwrap(), LibraryUpdate::BookFileActivity(library_model::BookFileActivity::Idle));
        let position = |book_id, time| publication(LibraryStateEntry::ReadingPosition { book_id, value: ReadingPositionState { location: BookLocation::Page(3), progress: book_model::ReadProgress::new(25.0).unwrap() } }, time);
        let progress = page(&[position(first, 10), publication(LibraryStateEntry::ChapterReadStatus { book_id: first, value: ChapterReadStatus::default() }, 10), position(second, 10)]);
        apply_response(&database, &events, &[], progress.clone()).await.unwrap();
        assert!(updates.try_recv().is_err(), "position and chapter status must not refresh the library UI");

        apply_response(&database, &events, &[], progress).await.unwrap();
        apply_response(&database, &events, &[], page(&[position(first, 9)])).await.unwrap();
        apply_response(&database, &events, &[], page(&[])).await.unwrap();
        assert!(updates.try_recv().is_err(), "repeated, stale, and empty pages must not refresh readers");

        let mixed = page(&[position(first, 11), publication(LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(9), name: "Remote shelf".into() }, 11)]);
        apply_response(&database, &events, &[], mixed.clone()).await.unwrap();
        assert_eq!(updates.try_recv().unwrap(), LibraryUpdate::Contents);
        assert!(updates.try_recv().is_err(), "a contents notification already includes progress changes");

        apply_response(&database, &events, &[], mixed).await.unwrap();
        let stale_contents = page(&[publication(LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(9), name: "Old shelf name".into() }, 9)]);
        apply_response(&database, &events, &[], stale_contents).await.unwrap();
        assert!(updates.try_recv().is_err(), "stale structural mutations must not reload annotations either");
    }
}

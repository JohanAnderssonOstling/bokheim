use super::*;
use crate::database::LibraryDatabase;
use axum::{
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use library_model::LibraryId;
use library_replica::LibraryStateEntry;
use library_services::events::LibraryEvents;
use std::sync::{Arc, Mutex};
use sync_common::{LibraryRevision, PullStateResponse, SyncExchangeRequest, SyncExchangeResponse, SyncGeneration};
use url::Url;

#[tokio::test]
#[ignore = "release benchmark; set SYNC_PIPELINE_BENCH_DB and SYNC_PIPELINE_BENCH_COUNT"]
async fn outbox_pipeline_performance() {
    use std::{hint::black_box, time::Instant};
    let mut db = LibraryDatabase::open(std::env::var("SYNC_PIPELINE_BENCH_DB").unwrap()).await.unwrap();
    db.run(move |database| database.initialize_library()).await.unwrap();
    let expected: usize = std::env::var("SYNC_PIPELINE_BENCH_COUNT").unwrap().parse().unwrap();
    let events = LibraryEvents::new();
    let client = http_response::client();
    db.events = events.clone();
    let engine = SyncEngine { database: &db, http_client: &client, library_id: LibraryId::from_u128(1), replica_id: ReplicaId::from_u128(2), server_url: &"http://127.0.0.1".parse().unwrap(), access_token: "unused" };
    let mut times = Vec::new();
    for _ in 0..8 {
        let started = Instant::now();
        let (_, mut remaining) = engine.prepare_exchange().await.unwrap();
        let (mut count, mut checksum, mut batches) = (0, 0, 0);
        loop {
            let batch = engine.next_push_batch(&mut remaining).await.unwrap();
            if batch.is_empty() {
                break;
            }
            count += batch.len();
            checksum += batch.iter().map(|p| p.publisher_seq.get()).sum::<u64>();
            batches += 1;
            black_box(batch);
        }
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(db.run(|database| database.sync_issue_details()).await.unwrap().is_empty());
        assert_eq!(count, expected);
        assert_eq!(checksum, expected as u64 * (expected as u64 + 1) / 2);
        black_box(batches);
    }
    times.remove(0);
    times.sort_by(f64::total_cmp);
    println!("PIPELINE count={expected} median_ms={:.3} samples={times:?}", times[3]);
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(line) = status.lines().find(|line| line.starts_with("VmHWM:")) {
            println!("PIPELINE {line}");
        }
    }
}

struct Server {
    generation: SyncGeneration,
    recovered: sync_common::StateDelivery,
    requests: Mutex<Vec<SyncExchangeRequest>>,
}

async fn exchange(State(server): State<Arc<Server>>, bytes: Bytes) -> Response {
    let request: SyncExchangeRequest = sync_common::http::decode(&bytes, sync_common::http::MAX_DECODED_REQUEST_BYTES).unwrap();
    let valid = request.cursor.belongs_to(server.generation);
    let needs_cell = request.cursor.field_revision.map_or(true, |revision| revision < server.recovered.revision);
    server.requests.lock().unwrap().push(request);
    if !valid {
        return StatusCode::GONE.into_response();
    }
    let head = LibraryRevision::new(1_100).unwrap();
    let response = SyncExchangeResponse {
        push: PushMutationsResponse { rejected: Vec::new() },
        pull: PullStateResponse {
            mutations: if needs_cell { vec![server.recovered.clone()] } else { Vec::new() },
            next_cursor: SyncCursor { generation: Some(server.generation), lifecycle_revision: Some(head), field_revision: Some(head) },
            has_more: false,
        },
    };
    sync_common::http::encode(&response).unwrap().into_response()
}

#[tokio::test]
async fn history_mismatch_recovers_and_republishes_original_versions() {
    check_history_recovery(false).await;
    check_history_recovery(true).await;
}

async fn check_history_recovery(recovering: bool) {
    let old_history = SyncGeneration::from_u128(1);
    let new_history = SyncGeneration::from_u128(2);
    let retained = LibraryStateEntry::DirectoryName { dir_id: library_model::DirId::from_u128(7), name: "Retained offline".into() }.publication(ReplicaId::from_u128(8), 50, ReplicaSeq::new(40).unwrap());
    let recovered = LibraryStateEntry::DirectoryName { dir_id: library_model::DirId::from_u128(9), name: "Previously skipped".into() }.publication(ReplicaId::from_u128(10), 60, ReplicaSeq::new(41).unwrap());
    let old_head = LibraryRevision::new(1_000).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut database = LibraryDatabase::open(root.path().join("sync.sqlite3")).await.unwrap();
    database.run(|database| database.initialize_library()).await.unwrap();
    let events = LibraryEvents::new();
    let retained_state = retained.clone().into_opaque().unwrap().state;
    database
        .run(move |database| {
            library_database::Database::prepare_sync_pull_response(
                &[],
                &PullStateResponse {
                    mutations: vec![sync_common::StateDelivery { state: retained_state, revision: old_head }],
                    next_cursor: SyncCursor { generation: Some(old_history), lifecycle_revision: Some(old_head), field_revision: Some(old_head) },
                    has_more: false,
                },
            )?(database)?;
            if recovering {
                database.sync_begin_cursor_recovery()?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let probe = rusqlite::Connection::open(database.path()).unwrap();
    probe.execute("DELETE FROM sync_outbox", []).unwrap();
    let server = Arc::new(Server { generation: new_history, recovered: sync_common::StateDelivery { state: recovered.clone().into_opaque().unwrap().state, revision: LibraryRevision::new(900).unwrap() }, requests: Mutex::new(Vec::new()) });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: Url = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
    let app = Router::new().route("/api/sync/exchange", post(exchange)).with_state(server.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = http_response::client();
    database.events = events.clone();
    let engine = SyncEngine { database: &database, http_client: &client, library_id: LibraryId::from_u128(11), replica_id: ReplicaId::from_u128(12), server_url: &url, access_token: "test-token" };
    engine.synchronize().await.unwrap();
    task.abort();
    let requests = server.requests.lock().unwrap();
    let offset = usize::from(!recovering);
    assert_eq!(requests.len(), offset + 2);
    if !recovering {
        assert_eq!(requests[0].cursor.generation, Some(old_history));
    }
    assert_eq!(requests[offset].cursor, SyncCursor::default());
    assert!(requests[offset].mutations.is_empty(), "recover server state before republishing");
    assert_eq!(requests[offset + 1].cursor.generation, Some(new_history));
    assert!(requests[offset + 1].mutations.len() >= 2);
    for expected in [&retained, &recovered] {
        let publication = requests[offset + 1].mutations.iter().find(|row| row.state.value.address == expected.state.value.address()).unwrap();
        assert_eq!(publication.state.version, expected.state.version, "recovery must not author a newer edit");
        assert_ne!(publication.publisher_seq, expected.publisher_seq);
    }
    let (cursor, recovering) = database.run(|database| Ok((database.sync_pull_cursor()?, database.sync_cursor_recovery_pending()?))).await.unwrap();
    assert_eq!(cursor.generation, Some(new_history));
    assert_eq!(cursor.lifecycle_revision, Some(LibraryRevision::new(1_100).unwrap()));
    assert_eq!(cursor.field_revision, Some(LibraryRevision::new(1_100).unwrap()));
    assert_eq!(probe.query_row("SELECT count(*) FROM sync_outbox", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert!(!recovering);
}

#[tokio::test]
async fn both_sync_modes_preserve_rejections_and_acknowledgements_when_pull_is_invalid() {
    use library_model::DirId;
    use sync_common::{MutationRejection, MutationRejectionReason};
    let app = Router::new().route(
        "/api/sync/exchange",
        post(|body: Bytes| async move {
            let request: SyncExchangeRequest = sync_common::http::decode(&body, sync_common::http::MAX_DECODED_REQUEST_BYTES).unwrap();
            assert_eq!(request.mutations.len(), 3);
            let response = SyncExchangeResponse {
                push: PushMutationsResponse {
                    rejected: vec![
                        MutationRejection { publisher_seq: ReplicaSeq::new(1).unwrap(), reason: MutationRejectionReason::InvalidPayload },
                        MutationRejection { publisher_seq: ReplicaSeq::new(2).unwrap(), reason: MutationRejectionReason::TimestampTooFarFuture },
                    ],
                },
                // Missing history makes this invalid for an active pull. An
                // upload-only library intentionally does not apply its pull.
                pull: PullStateResponse { mutations: Vec::new(), next_cursor: SyncCursor::default(), has_more: false },
            };
            sync_common::http::encode(&response).unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: Url = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = http_response::client();
    for active in [false, true] {
        let outbox = (1..=3).map(|seq| LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(seq.into()), name: format!("Shelf {seq}") }.publication(ReplicaId::from_u128(8), 1, ReplicaSeq::new(seq).unwrap())).collect::<Vec<_>>();
        let root = tempfile::tempdir().unwrap();
        let mut database = LibraryDatabase::open(root.path().join("sync.sqlite3")).await.unwrap();
        database.run(|database| database.initialize_library()).await.unwrap();
        let events = LibraryEvents::new();
        let probe = rusqlite::Connection::open(database.path()).unwrap();
        probe.execute("DELETE FROM sync_outbox", []).unwrap();
        for publication in outbox {
            let address = publication.state.value.address();
            probe
                .execute(
                    "INSERT INTO sync_outbox(replica_seq,state_kind,state_key,state_subkey,body,changed_at,winning_conflict_rank,winning_replica_id,winning_replica_seq) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    rusqlite::params![
                        publication.publisher_seq.get() as i64,
                        address.kind,
                        address.entity_key,
                        address.entity_subkey,
                        library_replica::storage::encode(&publication.state.value).unwrap(),
                        publication.state.version.changed_at as i64,
                        i64::from(u8::from(publication.state.version.conflict_rank)),
                        publication.state.version.replica_id.to_string(),
                        publication.state.version.replica_seq.get() as i64
                    ],
                )
                .unwrap();
        }
        database.events = events.clone();
        let engine = SyncEngine { database: &database, http_client: &client, library_id: LibraryId::from_u128(11), replica_id: ReplicaId::from_u128(12), server_url: &url, access_token: "test-token" };
        if active {
            assert!(engine.synchronize().await.is_err());
        } else {
            engine.drain_outbox().await.unwrap();
        }
        let (issues, cursor) = database.run(|database| Ok((database.sync_issue_summary()?, database.sync_pull_cursor()?))).await.unwrap();
        assert_eq!(issues.retryable, 1);
        assert_eq!(issues.rejected, 1);
        assert_eq!(probe.query_row("SELECT count(*) FROM sync_outbox", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(probe.query_row("SELECT replica_seq FROM sync_outbox", [], |row| row.get::<_, i64>(0).map(|value| value as u64)).unwrap(), 2);
        assert_eq!(cursor, SyncCursor::default());
    }
    task.abort();
}

#[tokio::test]
async fn lifecycle_rejections_defer_fields_on_later_storage_pages_in_both_modes() {
    use content_address::BookId;
    use library_model::DirId;
    use library_replica::BookLifecycleState;
    use sync_common::{MutationRejection, MutationRejectionReason, MAX_PUSH_MUTATIONS};
    let book = BookId::from_bytes([7; 32]);
    let rejected_id = ReplicaSeq::new(MAX_PUSH_MUTATIONS as u64 + 5).unwrap();
    let field_id = ReplicaSeq::new(MAX_PUSH_MUTATIONS as u64 + 6).unwrap();
    let requests = Arc::new(Mutex::new(Vec::<SyncExchangeRequest>::new()));
    let app = Router::new().route(
        "/api/sync/exchange",
        post({
            let requests = requests.clone();
            move |bytes: Bytes| {
                let requests = requests.clone();
                async move {
                    let request: SyncExchangeRequest = sync_common::http::decode(&bytes, sync_common::http::MAX_DECODED_REQUEST_BYTES).unwrap();
                    let rejected = if request.mutations.iter().any(|p| p.publisher_seq == rejected_id) { vec![MutationRejection { publisher_seq: rejected_id, reason: MutationRejectionReason::TimestampTooFarFuture }] } else { Vec::new() };
                    requests.lock().unwrap().push(request);
                    sync_common::http::encode(&SyncExchangeResponse {
                        push: PushMutationsResponse { rejected },
                        pull: PullStateResponse { mutations: Vec::new(), next_cursor: SyncCursor { generation: Some(SyncGeneration::from_u128(1)), ..Default::default() }, has_more: false },
                    })
                    .unwrap()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: Url = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = http_response::client();
    for active in [false, true] {
        requests.lock().unwrap().clear();
        let replica = ReplicaId::from_u128(8);
        let mut outbox: Vec<_> =
            (1..=MAX_PUSH_MUTATIONS as u64 + 4).map(|seq| LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(seq.into()), name: format!("Shelf {seq}") }.publication(replica, 1, ReplicaSeq::new(seq).unwrap())).collect::<Vec<_>>();
        outbox.push(LibraryStateEntry::BookLifecycle { book_id: book, value: BookLifecycleState::Present }.publication(replica, 1, rejected_id));
        outbox.push(LibraryStateEntry::Placement { dir_id: library_model::ROOT_DIR_ID, book_id: book, present: true, origin_folder_id: None }.publication(replica, 1, field_id));
        let root = tempfile::tempdir().unwrap();
        let mut database = LibraryDatabase::open(root.path().join("sync.sqlite3")).await.unwrap();
        database.run(|database| database.initialize_library()).await.unwrap();
        let events = LibraryEvents::new();
        let probe = rusqlite::Connection::open(database.path()).unwrap();
        probe.execute("DELETE FROM sync_outbox", []).unwrap();
        for publication in outbox {
            let address = publication.state.value.address();
            probe
                .execute(
                    "INSERT INTO sync_outbox(replica_seq,state_kind,state_key,state_subkey,body,changed_at,winning_conflict_rank,winning_replica_id,winning_replica_seq) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    rusqlite::params![
                        publication.publisher_seq.get() as i64,
                        address.kind,
                        address.entity_key,
                        address.entity_subkey,
                        library_replica::storage::encode(&publication.state.value).unwrap(),
                        publication.state.version.changed_at as i64,
                        i64::from(u8::from(publication.state.version.conflict_rank)),
                        publication.state.version.replica_id.to_string(),
                        publication.state.version.replica_seq.get() as i64
                    ],
                )
                .unwrap();
        }
        database.events = events.clone();
        let engine = SyncEngine { database: &database, http_client: &client, library_id: LibraryId::from_u128(11), replica_id: ReplicaId::from_u128(12), server_url: &url, access_token: "test-token" };
        if active { engine.synchronize().await } else { engine.drain_outbox().await }.unwrap();
        assert_eq!(database.run(|database| database.sync_issue_details()).await.unwrap().len(), 1);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].mutations[0].publisher_seq, rejected_id);
        assert!(requests.iter().all(|r| r.mutations.len() <= MAX_PUSH_MUTATIONS));
        assert!(requests.iter().flat_map(|r| &r.mutations).all(|p| p.publisher_seq != field_id));
        let queued = probe.prepare("SELECT replica_seq FROM sync_outbox ORDER BY replica_seq").unwrap().query_map([], |row| row.get::<_, i64>(0).map(|value| value as u64)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(queued, [rejected_id.get(), field_id.get()]);
    }
    task.abort();
}

#[tokio::test]
async fn oversized_values_do_not_block_later_storage_pages() {
    use library_model::DirId;
    use sync_common::MAX_PUSH_BATCH_BYTES;
    let outbox = (1..=5)
        .map(|seq| {
            LibraryStateEntry::DirectoryName { dir_id: DirId::from_u128(seq.into()), name: if seq == 1 { "x".repeat(MAX_PUSH_BATCH_BYTES + 1024) } else { format!("Shelf {seq}") } }.publication(
                ReplicaId::from_u128(8),
                1,
                ReplicaSeq::new(seq).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let root = tempfile::tempdir().unwrap();
    let mut database = LibraryDatabase::open(root.path().join("sync.sqlite3")).await.unwrap();
    database.run(|database| database.initialize_library()).await.unwrap();
    let events = LibraryEvents::new();
    let probe = rusqlite::Connection::open(database.path()).unwrap();
    probe.execute("DELETE FROM sync_outbox", []).unwrap();
    for publication in outbox {
        let address = publication.state.value.address();
        probe
            .execute(
                "INSERT INTO sync_outbox(replica_seq,state_kind,state_key,state_subkey,body,changed_at,winning_conflict_rank,winning_replica_id,winning_replica_seq) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rusqlite::params![
                    publication.publisher_seq.get() as i64,
                    address.kind,
                    address.entity_key,
                    address.entity_subkey,
                    if publication.publisher_seq.get() == 1 { vec![0; MAX_PUSH_BATCH_BYTES + 1024] } else { library_replica::storage::encode(&publication.state.value).unwrap() },
                    publication.state.version.changed_at as i64,
                    i64::from(u8::from(publication.state.version.conflict_rank)),
                    publication.state.version.replica_id.to_string(),
                    publication.state.version.replica_seq.get() as i64
                ],
            )
            .unwrap();
    }
    let client = http_response::client();
    database.events = events.clone();
    let engine = SyncEngine { database: &database, http_client: &client, library_id: LibraryId::from_u128(1), replica_id: ReplicaId::from_u128(2), server_url: &"http://127.0.0.1".parse().unwrap(), access_token: "unused" };
    let (_, mut outgoing) = engine.prepare_exchange().await.unwrap();
    let batch = engine.next_push_batch(&mut outgoing).await.unwrap();
    assert_eq!(batch.iter().map(|p| p.publisher_seq.get()).collect::<Vec<_>>(), [2, 3, 4, 5]);
    assert!(engine.next_push_batch(&mut outgoing).await.unwrap().is_empty());
    assert_eq!(database.run(|database| database.sync_issue_details()).await.unwrap().into_iter().map(|detail| detail.issue).collect::<Vec<_>>(), [MutationIssue::Untransmittable(ReplicaSeq::new(1).unwrap())]);
}

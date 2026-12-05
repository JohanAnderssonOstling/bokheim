use std::time::Instant;
use sync_common::transport;
use sync_common::{
    BookId, ConflictRank, LibraryId, LibraryRevision, MutationRejection, MutationRejectionReason, OpaquePublication, OpaqueStateEntry, PullStateResponse, PushMutationsResponse, ReplicaId, ReplicaSeq, StateAddress, StateDelivery,
    SyncCursor, SyncExchangeRequest, SyncExchangeResponse, VersionKey, Versioned,
};

fn response(cells: usize, payload_bytes: usize) -> SyncExchangeResponse {
    let replica = ReplicaId::from_u128(1);
    let mutations = (0..cells)
        .map(|index| {
            let sequence = index as u64 + 1;
            let book = BookId::from_bytes([index as u8; 32]);
            let address = if index % 2 == 0 {
                StateAddress { kind: "reading_position".into(), entity_key: book.into(), entity_subkey: "epub".into() }
            } else {
                StateAddress { kind: "directory_name".into(), entity_key: format!("cell-{index:05}").into(), entity_subkey: String::new() }
            };
            StateDelivery {
                state: Versioned {
                    value: OpaqueStateEntry { address, book: Some(book), bytes: (0..payload_bytes).map(|byte| byte as u8).collect() },
                    version: VersionKey::new(1, ConflictRank::Update, replica, ReplicaSeq::new(sequence).unwrap()),
                },
                revision: LibraryRevision::new(sequence).unwrap(),
            }
        })
        .collect();
    SyncExchangeResponse {
        push: PushMutationsResponse { rejected: vec![MutationRejection { publisher_seq: ReplicaSeq::new(1).unwrap(), reason: MutationRejectionReason::TimestampTooFarFuture }] },
        pull: PullStateResponse { mutations, next_cursor: SyncCursor { generation: Some(LibraryId::from_u128(2)), field_revision: LibraryRevision::new(cells as u64).ok(), ..SyncCursor::default() }, has_more: false },
    }
}

fn assert_response(decoded: SyncExchangeResponse, expected: &SyncExchangeResponse) {
    assert_eq!(decoded.push.rejected, expected.push.rejected);
    assert_eq!(decoded.pull.mutations, expected.pull.mutations);
    assert_eq!(decoded.pull.next_cursor, expected.pull.next_cursor);
    assert_eq!(decoded.pull.has_more, expected.pull.has_more);
}

#[test]
fn exchange_request_compact_reader_preserves_publication_metadata() {
    let expected = response(4, 256);
    let request = SyncExchangeRequest {
        library_id: LibraryId::from_u128(3),
        replica_id: ReplicaId::from_u128(1),
        cursor: expected.pull.next_cursor,
        mutations: expected.pull.mutations.into_iter().map(|delivery| OpaquePublication { publisher_seq: delivery.state.version.replica_seq, state: delivery.state }).collect(),
    };
    let bytes = transport::encode(&request).unwrap();
    assert_eq!(transport::encoded_len(&request).unwrap(), bytes.len());
    let decoded: SyncExchangeRequest = transport::decode(&bytes, transport::MAX_DECODED_REQUEST_BYTES).unwrap();
    assert_eq!(decoded.library_id, request.library_id);
    assert_eq!(decoded.replica_id, request.replica_id);
    assert_eq!(decoded.cursor, request.cursor);
    assert_eq!(decoded.mutations, request.mutations);
}

#[test]
fn compact_exchange_reads_empty_pull_push_and_request_lists() {
    let expected = SyncExchangeResponse { push: PushMutationsResponse { rejected: Vec::new() }, pull: PullStateResponse { mutations: Vec::new(), next_cursor: SyncCursor::default(), has_more: false } };
    let bytes = transport::encode(&expected).unwrap();
    assert_response(transport::decode(&bytes, transport::MAX_DECODED_RESPONSE_BYTES).unwrap(), &expected);
    let request = SyncExchangeRequest { library_id: LibraryId::from_u128(3), replica_id: ReplicaId::from_u128(1), cursor: SyncCursor::default(), mutations: Vec::new() };
    let decoded: SyncExchangeRequest = transport::decode(&transport::encode(&request).unwrap(), transport::MAX_DECODED_REQUEST_BYTES).unwrap();
    assert!(decoded.mutations.is_empty());
}

#[test]
fn counted_push_sizes_keep_exact_batch_limits_and_oversized_handling() {
    use sync_common::{MAX_PUSH_BATCH_BYTES, PushBatcher};
    let make_publication = |sequence, payload| {
        let state = response(1, payload).pull.mutations.remove(0).state;
        OpaquePublication { publisher_seq: ReplicaSeq::new(sequence).unwrap(), state }
    };
    let exact = make_publication(1, MAX_PUSH_BATCH_BYTES);
    assert!(exact.state.value.delivery_byte_budget() > sync_common::MAX_PULL_BATCH_BYTES);
    assert_eq!(sync_common::http::encoded_len(&exact).unwrap(), sync_common::http::encode(&exact).unwrap().len());
    let mut oversized = exact.clone();
    oversized.publisher_seq = ReplicaSeq::new(2).unwrap();
    oversized.state.value.bytes.resize(transport::MAX_DECODED_REQUEST_BYTES, 0);
    assert!(oversized.state.value.delivery_byte_budget() > transport::MAX_DECODED_REQUEST_BYTES);
    let small = make_publication(3, 2048);
    let mut batches = PushBatcher::default();
    for publication in [exact.clone(), oversized, small.clone()] {
        batches.push(publication).unwrap();
    }
    assert_eq!(batches.take_untransmittable(), vec![ReplicaSeq::new(2).unwrap()]);
    assert_eq!(batches.next_batch(), vec![exact]);
    assert_eq!(batches.next_batch(), vec![small]);
    assert!(batches.next_batch().is_empty());
    assert!(!batches.has_batch());
}

#[test]
fn deferred_books_stay_out_of_later_pushes() {
    use sync_common::{MAX_PUSH_BATCH_BYTES, PushBatcher};
    let state = response(1, MAX_PUSH_BATCH_BYTES).pull.mutations.remove(0).state;
    let exact = OpaquePublication { publisher_seq: ReplicaSeq::new(1).unwrap(), state };
    let book = exact.state.value.book.unwrap();
    let mut batcher = PushBatcher::default();
    batcher.push(exact.clone()).unwrap();
    assert!(batcher.has_batch());
    batcher.defer_book_fields(&[book]);
    assert!(!batcher.has_batch());
    assert!(batcher.next_batch().is_empty());
    let mut oversized = exact.clone();
    oversized.state.value.bytes.resize(transport::MAX_DECODED_REQUEST_BYTES, 0);
    batcher.push(oversized).unwrap();
    assert!(batcher.take_untransmittable().is_empty());
    batcher.push(exact.clone()).unwrap();
    assert!(batcher.next_batch().is_empty());
    assert!(!batcher.has_batch());
}

#[test]
fn incremental_batching_preserves_preloaded_batch_boundaries() {
    use sync_common::PushBatcher;
    let publications: Vec<_> = response(40, 128 * 1024).pull.mutations.into_iter().map(|delivery| OpaquePublication { publisher_seq: delivery.state.version.replica_seq, state: delivery.state }).collect();
    let mut preloaded = PushBatcher::default();
    for publication in publications.clone() {
        preloaded.push(publication).unwrap();
    }
    let mut expected = Vec::new();
    loop {
        let batch = preloaded.next_batch();
        if batch.is_empty() {
            break;
        }
        expected.push(batch);
    }
    let mut incremental = PushBatcher::default();
    let mut actual = Vec::new();
    for publication in publications {
        incremental.push(publication).unwrap();
        if incremental.has_batch() {
            actual.push(incremental.next_batch());
        }
    }
    loop {
        let batch = incremental.next_batch();
        if batch.is_empty() {
            break;
        }
        actual.push(batch);
    }
    assert_eq!(actual, expected);
}

#[test]
fn deferred_books_preserve_other_publications() {
    let publications: Vec<_> = response(40, 16).pull.mutations.into_iter().map(|delivery| OpaquePublication { publisher_seq: delivery.state.version.replica_seq, state: delivery.state }).collect();
    for count in [0, 1, 15, 16, 32] {
        let books: Vec<_> = (0..count).map(|index| BookId::from_bytes([index as u8; 32])).collect();
        let expected: Vec<_> = publications.iter().filter(|publication| !publication.state.value.book.is_some_and(|book| books.contains(&book))).cloned().collect();
        let mut batcher = sync_common::PushBatcher::default();
        for publication in publications.clone() {
            batcher.push(publication).unwrap();
        }
        batcher.defer_book_fields(&books);
        assert_eq!(batcher.next_batch(), expected);
        assert!(batcher.next_batch().is_empty());
    }
}

#[test]
#[ignore = "release benchmark of push batch sizing"]
fn sync_push_batch_performance() {
    for (name, cells, payload) in [("small", 1000, 128), ("large", 30, 128 * 1024)] {
        let publications: Vec<_> = response(cells, payload).pull.mutations.into_iter().map(|delivery| OpaquePublication { publisher_seq: delivery.state.version.replica_seq, state: delivery.state }).collect();
        let mut samples = Vec::new();
        for _ in 0..11 {
            let input = publications.clone();
            let started = Instant::now();
            let mut batcher = sync_common::PushBatcher::default();
            for publication in input {
                batcher.push(publication).unwrap();
            }
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            assert!(batcher.take_untransmittable().is_empty());
            let mut count = 0;
            loop {
                let batch = batcher.next_batch();
                if batch.is_empty() {
                    break;
                }
                count += batch.len();
            }
            assert_eq!(count, cells);
        }
        samples.remove(0);
        samples.sort_by(f64::total_cmp);
        println!("SIZING case={name} cells={cells} median_ms={:.3}", samples[5]);
    }
}

#[test]
#[ignore = "release benchmark of successful and rejected outbox batches"]
fn sync_outbox_queue_performance() {
    for cells in [1_000, 10_000, 100_000] {
        let publications: Vec<_> = response(cells, 128).pull.mutations.into_iter().map(|delivery| OpaquePublication { publisher_seq: delivery.state.version.replica_seq, state: delivery.state }).collect();
        for failed_books in [0, 128] {
            let books: Vec<_> = (0..failed_books).map(|index| BookId::from_bytes([index as u8; 32])).collect();
            let mut samples = Vec::new();
            let mut drained = 0;
            for _ in 0..7 {
                let mut batcher = sync_common::PushBatcher::default();
                for publication in publications.clone() {
                    batcher.push(publication).unwrap();
                }
                drained = 0;
                let started = Instant::now();
                batcher.defer_book_fields(&books);
                loop {
                    let batch = batcher.next_batch();
                    if batch.is_empty() {
                        break;
                    }
                    drained += batch.len();
                    batcher.defer_book_fields(&[]);
                }
                samples.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            samples.remove(0);
            samples.sort_by(f64::total_cmp);
            println!("QUEUE cells={cells} failed_books={failed_books} drained={drained} median_ms={:.3}", samples[3]);
        }
    }
}

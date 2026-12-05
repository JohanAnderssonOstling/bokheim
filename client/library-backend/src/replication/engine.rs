//! State synchronization against the library database and its event router.

use crate::replication::error::SyncError;
use crate::replication::state_sync;
use content_address::BookId;
use library_database::{DatabaseClient, OutboxScan};
use library_model::{DirId, LibraryId};
use library_services::events::LibraryEvents;
use std::collections::HashSet;
use sync_common::{MutationIssue, OpaquePublication, PushBatcher, PushMutationsResponse, ReplicaId, ReplicaSeq, SyncCursor, validate_pull_batch, validate_push_response};
use url::Url;

#[derive(Debug, Default)]
pub(crate) struct SyncOutcome {
    pub books: HashSet<BookId>,
    pub directories: HashSet<DirId>,
    pub(crate) pull_cursor: Option<SyncCursor>,
}

struct SubmittedBatch {
    ids: Vec<ReplicaSeq>,
    creations: Vec<(ReplicaSeq, BookId)>,
}

impl SubmittedBatch {
    fn new(mutations: &[OpaquePublication]) -> Self {
        Self {
            ids: mutations.iter().map(|mutation| mutation.publisher_seq).collect(),
            creations: mutations.iter().filter(|mutation| mutation.state.value.address.kind == "book_lifecycle").filter_map(|mutation| mutation.state.value.address.entity_key.book().map(|book| (mutation.publisher_seq, book))).collect(),
        }
    }

    fn defer_rejected_fields(&self, remaining: &mut Outgoing, response: &PushMutationsResponse) {
        if self.creations.is_empty() || response.rejected.is_empty() {
            return;
        }
        let rejected: HashSet<_> = response.rejected.iter().map(|rejection| rejection.publisher_seq).collect();
        let books = self.creations.iter().filter(|(id, _)| rejected.contains(id)).map(|(_, book)| *book).collect::<Vec<_>>();
        remaining.batches.defer_book_fields(&books);
    }
}

#[derive(Default)]
struct Outgoing {
    scan: Option<OutboxScan>,
    batches: PushBatcher,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PullPolicy {
    Ignore,
    Apply,
}

pub struct SyncEngine<'a> {
    pub(crate) database: &'a DatabaseClient,
    pub(crate) events: &'a LibraryEvents,
    pub(crate) http_client: &'a reqwest::Client,
    pub(crate) library_id: LibraryId,
    pub(crate) replica_id: ReplicaId,
    pub(crate) server_url: &'a Url,
    pub(crate) access_token: &'a str,
}

impl SyncEngine<'_> {
    /// Publish only committed local mutations. Exchange replies may contain a
    /// pull page, but an inactive library must neither apply nor advance it.
    pub async fn drain_outbox(&self) -> Result<(), SyncError> {
        let (_, mut remaining) = self.prepare_exchange().await?;
        let mut result = SyncOutcome::default();
        self.exchange_until_idle(SyncCursor::default(), &mut remaining, &mut result, PullPolicy::Ignore).await.map(|_| ())
    }

    pub async fn synchronize(&self) -> Result<SyncOutcome, SyncError> {
        let mut recovered = if self.database.run(|database| database.sync_cursor_recovery_pending()).await? { self.resume_cursor_recovery().await? } else { SyncOutcome::default() };
        for attempt in 0..2 {
            let (cursor, remaining) = self.prepare_exchange().await?;
            let cursor = recovered.pull_cursor.take().unwrap_or(cursor);
            match self.exchange_prepared(cursor, remaining).await {
                Ok(mut result) => {
                    result.books.extend(recovered.books);
                    result.directories.extend(recovered.directories);
                    return Ok(result);
                }
                Err(SyncError::CursorRejected) if attempt == 0 => {
                    self.database.run(|database| database.sync_begin_cursor_recovery()).await?;
                    recovered = self.resume_cursor_recovery().await?;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("cursor recovery retry must return")
    }

    async fn resume_cursor_recovery(&self) -> Result<SyncOutcome, SyncError> {
        let mut result = SyncOutcome::default();
        let mut remaining = Outgoing::default();
        let cursor = self.exchange_until_idle(SyncCursor::default(), &mut remaining, &mut result, PullPolicy::Apply).await?;
        let mut after = None;
        let mut inserted = 0;
        loop {
            let (next, count) = self.database.run(move |database| database.sync_recover_state_page(after.as_ref())).await?;
            inserted += count;
            if next.is_none() {
                break;
            }
            after = next;
            // Commit each page before yielding to keep the browser responsive.
            tokio::task::yield_now().await;
            #[cfg(target_arch = "wasm32")]
            client_platform_runtime::executor::sleep(std::time::Duration::from_millis(1)).await.map_err(library_database::DatabaseError::from)?;
        }
        log::warn!("Recovered a rejected synchronization cursor and queued {inserted} canonical cells for republishing");
        result.pull_cursor = Some(cursor);
        Ok(result)
    }

    async fn exchange_prepared(&self, starting_cursor: SyncCursor, mut remaining: Outgoing) -> Result<SyncOutcome, SyncError> {
        let mut trace = sync_transport::PerformanceTrace::new("sync_exchange", "prepare_request");
        log::debug!(target: "sync_performance", "trace_id={} library_id={} initial_cursor={:?} from_zero={}", trace.id(), self.library_id, starting_cursor, starting_cursor == SyncCursor::default());
        let mut result = SyncOutcome::default();
        trace.phase("pages");
        result.pull_cursor = Some(self.exchange_until_idle(starting_cursor, &mut remaining, &mut result, PullPolicy::Apply).await?);
        trace.finish(true);
        Ok(result)
    }

    async fn prepare_exchange(&self) -> Result<(SyncCursor, Outgoing), SyncError> {
        Ok(self
            .database
            .run(|database| {
                let mut trace = sync_transport::PerformanceTrace::new("sync_prepare", "read_cursor");
                let cursor = database.sync_pull_cursor()?;
                trace.phase("prepare_outbox");
                let remaining = Outgoing { scan: Some(database.sync_prepare_outbox()?), ..Default::default() };
                trace.finish(true);
                Ok((cursor, remaining))
            })
            .await?)
    }

    async fn next_push_batch(&self, remaining: &mut Outgoing) -> Result<Vec<OpaquePublication>, SyncError> {
        while !remaining.batches.has_batch() {
            let Some(mut scan) = remaining.scan.take() else { break };
            let (page, scan) = self.database.run(move |database| Ok((database.sync_next_outbox_page(&mut scan)?, scan))).await?;
            if page.is_empty() {
                break;
            }
            remaining.scan = Some(scan);
            // Pages are bounded by SQLite; the existing batcher owns their
            // publications and enforces the request limits when draining them.
            for publication in page {
                remaining.batches.push(publication).map_err(SyncError::failed)?;
            }
        }
        let issues = remaining.batches.take_untransmittable().into_iter().map(MutationIssue::Untransmittable).collect::<Vec<_>>();
        self.record_issues(issues).await?;
        Ok(remaining.batches.next_batch())
    }

    async fn prepare_acknowledgements(&self, submitted: &SubmittedBatch, response: &PushMutationsResponse) -> Result<Vec<ReplicaSeq>, SyncError> {
        let validated = validate_push_response(&submitted.ids, response).map_err(SyncError::failed)?;
        self.record_issues(validated.issues).await?;
        Ok(validated.completed)
    }

    async fn exchange_until_idle(&self, mut cursor: SyncCursor, remaining: &mut Outgoing, result: &mut SyncOutcome, pull: PullPolicy) -> Result<SyncCursor, SyncError> {
        let mut page_number = 0_u64;
        let mut requested = self.next_push_batch(remaining).await?;
        if requested.is_empty() && pull == PullPolicy::Ignore {
            return Ok(cursor);
        }
        loop {
            page_number += 1;
            let mut trace = sync_transport::PerformanceTrace::new("sync_page", "prepare_request");
            let submitted = SubmittedBatch::new(&requested);
            log::debug!(target: "sync_performance", "trace_id={} library_id={} page={page_number} push_count={} cursor={cursor:?}", trace.id(), self.library_id, requested.len());
            trace.phase("http_roundtrip");
            let response = sync_transport::exchange_changes(self.http_client, self.server_url, self.access_token, self.library_id, self.replica_id, requested, cursor).await?;
            trace.phase("validate_response");
            log::debug!(target: "sync_performance", "trace_id={} accepted={} rejected={} pull_count={} has_more={}", trace.id(), submitted.ids.len().saturating_sub(response.push.rejected.len()), response.push.rejected.len(), response.pull.mutations.len(), response.pull.has_more);
            let acknowledgements = self.prepare_acknowledgements(&submitted, &response.push).await?;
            let has_more = pull == PullPolicy::Apply && response.pull.has_more;
            if pull == PullPolicy::Apply {
                if let Err(error) = validate_pull_batch(&response.pull, cursor) {
                    // Preserve the old failure policy: a malformed pull response
                    // must not discard independently valid push acknowledgments.
                    state_sync::acknowledge(self.database, self.events, &acknowledgements).await?;
                    return Err(SyncError::failed(error));
                }
                // Include replayed cells: the previous attempt may have committed
                // metadata before its physical changes finished.
                result.books.extend(response.pull.mutations.iter().filter_map(|change| change.state.value.address.entity_key.book()));
                result.directories.extend(response.pull.mutations.iter().filter_map(|change| {
                    let address = &change.state.value.address;
                    let directory = if address.kind.starts_with("directory_") {
                        address.entity_key.text()
                    } else if address.kind == "placement" {
                        Some(address.entity_subkey.as_str())
                    } else {
                        None
                    }?;
                    DirId::parse_str(directory).ok()
                }));
                cursor = response.pull.next_cursor;
                trace.phase("apply_local_transaction");
                state_sync::apply_response(self.database, self.events, &acknowledgements, response.pull).await?;
            } else {
                state_sync::acknowledge(self.database, self.events, &acknowledgements).await?;
            }
            submitted.defer_rejected_fields(remaining, &response.push);
            trace.finish(true);
            requested = self.next_push_batch(remaining).await?;
            if requested.is_empty() && !has_more {
                return Ok(cursor);
            }
        }
    }

    async fn record_issues(&self, issues: Vec<MutationIssue>) -> Result<(), SyncError> {
        if !issues.is_empty() {
            self.database.run(move |database| database.sync_record_mutation_issues(&issues)).await?;
            self.events.contents_changed();
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "engine_tests.rs"]
mod tests;

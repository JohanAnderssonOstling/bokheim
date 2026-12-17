//! Sync outbox snapshots and acknowledgements.

use crate::CommittedChange;
use crate::query_methods::{blob_column, text_column};
pub(crate) use crate::sync::SyncOutboxSql;
use crate::sync::apply::decode_version;
use crate::sync::MutationIssuesSql;
pub(crate) use crate::{Database, DatabaseError};
use library_replica::{LibraryStateEntry, storage};
use rusqlite::{Connection, Row, named_params};
pub(crate) use sync_common::ReplicaSeq;
use sync_common::StateKey;
use sync_common::{OpaquePublication, OpaqueStateEntry};

const OUTBOX_PAGE_ROWS: usize = 256;
const OUTBOX_PAGE_BYTES: usize = 256 * 1024;

// Sync outbox snapshots and acknowledgements.
//
// The orchestrator reads a publishable snapshot, performs its network work
// with no database reference held, then commits acknowledgements back in
// caller-sized batches. Pages use short reads without a writer.

fn decode_outbox_row(row: &Row<'_>) -> Result<OpaquePublication, DatabaseError> {
    let sequence: i64 = row.get(4)?;
    let corrupt = |reason: &'static str| DatabaseError::from(format!("corrupt local sync mutation at replica sequence {sequence}: {reason}"));
    let bytes = blob_column(row, 2)?;
    let body: LibraryStateEntry = storage::decode(bytes).map_err(|_| corrupt("body is not a canonical mutation"))?;
    let (kind, key, subkey) = crate::sync::apply::sync_state_identity(&body);
    if text_column(row, 0)? != kind || row.get::<_, StateKey>(1)? != key || text_column(row, 5)? != subkey {
        return Err(corrupt("stored coalescing identity does not match the mutation body"));
    }
    let publisher_seq = ReplicaSeq::new(u64::try_from(sequence).map_err(|_| corrupt("negative replica sequence"))?).map_err(|_| corrupt("replica sequence must be positive"))?;
    let version = decode_version(row.get(3)?, row.get(6)?, text_column(row, 7)?, row.get(8)?, [3, 6, 7, 8])?;
    if version.conflict_rank != body.conflict_rank() {
        return Err(corrupt("winning version does not match its value"));
    }
    Ok(sync_common::Publication { publisher_seq, state: sync_common::Versioned { value: OpaqueStateEntry { address: body.address(), book: body.book(), bytes: bytes.to_vec() }, version } })
}

/// Fixed queue bounds. No database lease.
pub struct OutboxScan {
    through: i64,
    after: i64,
    lifecycles: Option<bool>,
}

fn record_corrupt_publication(connection: &Connection, sequence: i64, error: &DatabaseError) -> Result<(), DatabaseError> {
    let sequence_id = ReplicaSeq::new(u64::try_from(sequence)?)?;
    let issue = sync_common::wire::encode(&sync_common::MutationIssue::Untransmittable(sequence_id))?;
    connection.sync_issue_record(sequence, 2, &issue)?;
    log::error!("sync publication {sequence} was isolated without deleting it: {error}");
    Ok(())
}

impl Database {
    /// Fixes the end of an upload scan so continuous local edits cannot keep
    /// it running. The coordinator pages up to this sequence number.
    pub fn sync_outbox_watermark(&self) -> Result<i64, DatabaseError> {
        Ok(self.connection.sync_outbox_watermark(|row| row.get(0))?)
    }

    /// Capture queue bounds with one read. Entries are complete when scheduled.
    pub fn sync_outbox_scan(&self) -> Result<OutboxScan, DatabaseError> {
        Ok(OutboxScan { through: self.sync_outbox_watermark()?, after: i64::MIN, lifecycles: Some(true) })
    }

    /// Read bounded pages without reserving the writer.
    /// Corrupt publications receive diagnostics after releasing the reader.
    /// Lifecycles precede fields across the entire watermark, not just each page.
    pub fn sync_next_outbox_page(&self, scan: &mut OutboxScan) -> Result<Vec<OpaquePublication>, DatabaseError> {
        while let Some(lifecycles) = scan.lifecycles {
            let (page, after, done) = self.read_publication_page(scan.after, scan.through, lifecycles)?;
            scan.after = after;
            if done {
                scan.lifecycles = lifecycles.then_some(false);
                scan.after = i64::MIN;
            }
            if !page.is_empty() {
                return Ok(page);
            }
        }
        Ok(Vec::new())
    }

    // Stream each SQL page, stop at
    // the publication budget, and keep corrupt diagnostics within the row bound.
    fn read_publication_page(&self, after: i64, through: i64, lifecycles: bool) -> Result<(Vec<OpaquePublication>, i64, bool), DatabaseError> {
        let mut corrupt = Vec::new();
        let result = (|| -> Result<_, DatabaseError> {
            let mut statement = self.connection.prepare_cached(include_str!("sql/outbox_page.sql"))?;
            let mut mutations = Vec::new();
            let mut bytes = 0usize;
            let mut scanned_through = after;
            let mut rows = statement.query(named_params! { ":after": scanned_through, ":through": through, ":limit": OUTBOX_PAGE_ROWS as i64, ":lifecycles": lifecycles })?;
            let mut scanned = 0;
            while let Some(row) = rows.next()? {
                let sequence: i64 = row.get(4)?;
                let mutation = match decode_outbox_row(row) {
                    Ok(mutation) => mutation,
                    Err(error) => {
                        corrupt.push((sequence, error));
                        scanned_through = sequence;
                        scanned += 1;
                        continue;
                    }
                };
                let body_bytes = mutation.state.value.bytes.len();
                if !mutations.is_empty() && body_bytes > OUTBOX_PAGE_BYTES.saturating_sub(bytes) {
                    // Leave this row for the next bounded page.
                    return Ok((mutations, scanned_through, false));
                }
                scanned_through = sequence;
                scanned += 1;
                bytes += body_bytes;
                mutations.push(mutation);
                if bytes >= OUTBOX_PAGE_BYTES || mutations.len() >= OUTBOX_PAGE_ROWS {
                    return Ok((mutations, scanned_through, false));
                }
            }
            Ok((mutations, scanned_through, scanned < OUTBOX_PAGE_ROWS))
        })()?;
        // Finish the read before writing durable per-entry diagnostics. Leave
        // corrupt rows intact, excluded until a newer edit supersedes them.
        if !corrupt.is_empty() {
            self.write(|tx| {
                for (sequence, error) in &corrupt {
                    record_corrupt_publication(tx, *sequence, error)?;
                }
                Ok(())
            })?;
        }
        Ok(result)
    }

    /// Acknowledges exactly these publisher sequences in one transaction. Callers
    /// batch large id sets into repeated calls; batching policy belongs to
    /// the orchestrator, not to storage.
    pub fn sync_acknowledge_mutations(&self, ids: &[ReplicaSeq]) -> Result<(), DatabaseError> {
        if ids.is_empty() {
            return Ok(());
        }
        let payload = serde_json::to_string(ids)?;
        self.write(|transaction| {
            transaction.sync_acknowledge_mutations(&payload)?;
            transaction.changed(CommittedChange::SyncStatus);
            Ok(())
        })
    }
}

#[cfg(test)]
mod performance_tests {
    use super::*;

    #[test]
    fn outbox_pages_do_not_reserve_a_writer_or_include_later_edits() {
        let path = std::env::temp_dir().join(format!("prepared-outbox-{}.db", uuid::Uuid::new_v4()));
        let db = Database::open(&path).unwrap();
        db.initialize_library().unwrap();
        db.create_directory_with_id(&uuid::Uuid::from_u128(1), &library_model::ROOT_DIR_ID, &"First".into()).unwrap();
        let mut scan = db.sync_outbox_scan().unwrap();
        db.create_directory_with_id(&uuid::Uuid::from_u128(2), &library_model::ROOT_DIR_ID, &"Later".into()).unwrap();
        db.connection.busy_timeout(std::time::Duration::from_millis(100)).unwrap();
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let page = db.sync_next_outbox_page(&mut scan).unwrap();
        assert!(!page.is_empty());
        assert!(page.iter().all(|p| p.publisher_seq.get() as i64 <= scan.through));
        assert!(db.sync_next_outbox_page(&mut scan).unwrap().is_empty());
        writer.execute_batch("ROLLBACK").unwrap();
        let later: bool = db.connection.query_row("SELECT EXISTS(SELECT 1 FROM sync_outbox WHERE replica_seq>?1)", [scan.through], |row| row.get(0)).unwrap();
        assert!(later, "the scan must leave later edits queued");
        drop(writer);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}

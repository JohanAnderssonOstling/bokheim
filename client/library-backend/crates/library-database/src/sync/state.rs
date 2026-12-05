//! Sync cursor and recovery primitives.

use crate::query_methods::{first_column, optional_text_column, parse_uuid_column, query_last, query_rows};
use crate::shared_sql::SharedSql;
use crate::sync::{SyncStateSql, read_pull_cursor, write_pull_cursor};
use crate::{Database, DatabaseError};
use sync_common::StateKey;

// Sync cursor and recovery primitives.
//
// Each method is one bounded read or one bounded write in its own
// transaction. Page- and chunk-sized looping belongs to the orchestrator,
// which drives these methods and the network between them.

use sync_common::{ReplicaId, StateAddress, SyncCursor};

impl Database {
    /// Reads the server history and both pull checkpoints together.
    pub fn sync_pull_cursor(&self) -> Result<SyncCursor, DatabaseError> {
        read_pull_cursor(&self.connection)
    }

    /// Checkpoint an incoming exchange only after its required file changes finish.
    pub fn sync_complete_pull(&self, cursor: &SyncCursor, completed_at: u64) -> Result<(), DatabaseError> {
        self.write(|tx| {
            write_pull_cursor(tx, cursor)?;
            self.set_last_successful_sync_at(completed_at)
        })
    }

    /// Whether a rejected cursor still needs recovery.
    pub fn sync_cursor_recovery_pending(&self) -> Result<bool, DatabaseError> {
        let pending = self.connection.sync_cursor_recovery_pending(|row| row.get::<_, Option<i64>>(0))?;
        Ok(pending == Some(1))
    }

    /// Clears the generation and both checkpoints, persisting the recovery marker.
    pub fn sync_begin_cursor_recovery(&self) -> Result<(), DatabaseError> {
        self.connection.sync_begin_cursor_recovery().map(|_| ()).map_err(Into::into)
    }

    pub fn replica_id(&self) -> Result<Option<ReplicaId>, DatabaseError> {
        Ok(query_last(|read| self.connection.shared_owner_replica_id(read), |row| optional_text_column(row, 0)?.map(|value| parse_uuid_column(value, 0)).transpose())?.flatten())
    }

    pub fn set_last_successful_sync_at(&self, value: u64) -> Result<(), DatabaseError> {
        use crate::assets::ActivitySql;
        self.connection.activity_set_last_successful_sync_at(crate::sync::storage_i64(value, "last sync timestamp")?)?;
        Ok(())
    }

    pub fn server_library_created(&self) -> Result<Option<String>, DatabaseError> {
        Ok(first_column::<Option<String>>(|read| self.connection.shared_owner_server_library_created(read))?.flatten())
    }

    /// Confirm registration, returning whether the saved identity changed.
    pub fn set_server_library_created(&self, identity: &str) -> Result<bool, DatabaseError> {
        use crate::OwnerSql;
        Ok(self.connection.owner_set_server_library_created(identity)? != 0)
    }

    /// Requeue one bounded page of canonical state after a rejected cursor.
    /// Existing outbox identities survive replay; only an empty final page
    /// clears the durable recovery marker.
    pub fn sync_recover_state_page(&self, after: Option<&StateAddress>) -> Result<(Option<StateAddress>, usize), DatabaseError> {
        let start = StateKey::Text(String::new());
        let (kind, key, subkey) = after.map(|cell| (cell.kind.as_str(), &cell.entity_key, cell.entity_subkey.as_str())).unwrap_or(("", &start, ""));
        let mut cells = query_rows(|read| self.connection.sync_state_inventory_page(kind, key, subkey, read), |row| Ok(StateAddress { kind: row.get(0)?, entity_key: row.get(1)?, entity_subkey: row.get(2)? }))?;
        if cells.is_empty() {
            self.connection.sync_clear_cursor_recovery()?;
            return Ok((None, 0));
        }
        let inserted = self.write(|tx| {
            let mut inserted = 0;
            for cell in &cells {
                inserted += usize::from(crate::sync::apply::registers::recover(tx, cell)?);
            }
            Ok(inserted)
        })?;
        Ok((cells.pop(), inserted))
    }
}

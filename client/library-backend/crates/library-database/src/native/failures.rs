//! Library files that could not be imported, remembered so scans do not
//! inspect an unchanged broken file again.

use super::{Database, DatabaseError};
use library_model::FailedFileReason;
use std::collections::HashMap;

/// A library file that failed inspection at this fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedFile {
    pub relative_path: String,
    pub fingerprint: u64,
    pub reason: FailedFileReason,
}

impl Database {
    pub fn failed_files(&self) -> Result<HashMap<String, FailedFile>, DatabaseError> {
        let mut statement = self.connection.prepare_cached("SELECT relative_path,fingerprint,reason FROM local_file_failure")?;
        let rows = statement.query_map([], |row| Ok(FailedFile { relative_path: row.get(0)?, fingerprint: u64::from_le_bytes(row.get(1)?), reason: stored_reason(row.get(2)?)? }))?;
        Ok(rows.map(|row| row.map(|file| (file.relative_path.clone(), file))).collect::<Result<_, _>>()?)
    }

    pub fn failed_file_count(&self) -> Result<usize, DatabaseError> {
        let count: i64 = self.connection.query_row("SELECT count(*) FROM local_file_failure", [], |row| row.get(0))?;
        Ok(usize::try_from(count)?)
    }

    /// Add failures from an explicit import or a partial scan.
    pub fn record_failed_files(&self, files: &[FailedFile]) -> Result<(), DatabaseError> {
        self.write(|transaction| insert(transaction, files))
    }

    /// A complete scan saw every file, so its list replaces the stored one.
    pub fn replace_failed_files(&self, files: &[FailedFile]) -> Result<(), DatabaseError> {
        self.write(|transaction| {
            transaction.execute("DELETE FROM local_file_failure", [])?;
            insert(transaction, files)
        })
    }
}

fn insert(connection: &rusqlite::Connection, files: &[FailedFile]) -> Result<(), DatabaseError> {
    let mut statement = connection.prepare_cached("INSERT INTO local_file_failure(relative_path,fingerprint,reason) VALUES(?1,?2,?3) ON CONFLICT(relative_path) DO UPDATE SET fingerprint=excluded.fingerprint,reason=excluded.reason")?;
    for file in files {
        let reason = match file.reason {
            FailedFileReason::Unreadable => 0,
            FailedFileReason::PermissionDenied => 1,
        };
        statement.execute(rusqlite::params![file.relative_path, file.fingerprint.to_le_bytes(), reason])?;
    }
    Ok(())
}

fn stored_reason(value: i64) -> rusqlite::Result<FailedFileReason> {
    match value {
        0 => Ok(FailedFileReason::Unreadable),
        1 => Ok(FailedFileReason::PermissionDenied),
        other => Err(rusqlite::Error::IntegralValueOutOfRange(2, other)),
    }
}

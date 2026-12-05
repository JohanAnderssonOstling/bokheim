//! Owned byte-range access to browser-backed readers.

use crate::web_storage::{FileReader, StorageError};
use std::io::{Seek, SeekFrom};

/// Pins a stored generation until the owning subscription is dropped.
pub struct ReaderLease {
    reader: FileReader,
}

impl ReaderLease {
    pub fn new(mut reader: FileReader) -> Result<(u64, Self), StorageError> {
        let length = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        Ok((length, Self { reader }))
    }

    pub fn read_range(&mut self, offset: u64, length: usize) -> Result<Vec<u8>, StorageError> {
        if length > 256 * 1024 {
            return Err("book range exceeds limit".into());
        }
        crate::reader::read_range(&mut self.reader, offset, length).map_err(StorageError::from)
    }
}

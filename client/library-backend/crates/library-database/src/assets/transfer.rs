use super::TransfersSql;
use crate::books::audiobook::{chapters_from_navigation, track_title_hints};
use crate::placements::{directory_exists_in, live_book_placements_in, occupied_file_names_in, parse_dir_id};
use crate::query_methods::{blob_column, optional_blob_column, try_for_each_row};
use crate::shared_sql::SharedSql;
use crate::{Database, DatabaseError, NativeBookSnapshot};
use book_model::{BookFormat, BookTocEntry};
use content_address::BookId;
use library_model::{DirId, ROOT_DIR_ID};

impl Database {
    /// Select one live destination, or recheck a planned directory, under one
    /// read snapshot. Publication compares its path and byte layout afterward.
    pub fn book_download_snapshot(&self, hash: &BookId, directory: Option<DirId>) -> Result<Option<NativeBookSnapshot>, DatabaseError> {
        let transaction = self.connection.unchecked_transaction()?;
        let destinations = live_book_placements_in(&transaction, hash)?;
        let directory = directory.map(|id| id.to_string());
        let Some((directory, name, relative_path, _)) = destinations.into_iter().find(|(id, _, _, _)| directory.as_ref().is_none_or(|directory| id == directory)) else { return Ok(None) };
        if !directory_exists_in(&transaction, &ROOT_DIR_ID.to_string())? {
            return Ok(None);
        }
        let mut metadata = None;
        try_for_each_row(
            |read| transaction.transfer_download_metadata(hash, read),
            |row| {
                let format = row.get::<_, Option<i64>>(0)?.and_then(BookFormat::from_code).ok_or_else(|| DatabaseError::from("book has no known format"))?;
                let mut track_titles = Vec::new();
                if format == BookFormat::Mp3Folder
                    && let Some(duration) = row.get::<_, Option<i64>>(1)?.filter(|duration| *duration > 0)
                {
                    let entries: Vec<BookTocEntry> = crate::stored_document::decode(blob_column(row, 2)?)?;
                    let tracks = optional_blob_column(row, 3)?.map(crate::stored_document::decode).transpose()?;
                    let chapters = chapters_from_navigation(&entries, duration as u64).collect::<Vec<_>>();
                    track_titles = track_title_hints(*hash, &chapters, tracks);
                }
                metadata = Some((format, track_titles));
                Ok(())
            },
        )?;
        let Some((format, audiobook_track_titles)) = metadata else { return Ok(None) };
        let occupied_names = occupied_file_names_in(&transaction, &directory)?;
        let book = NativeBookSnapshot { book_id: *hash, directory: parse_dir_id(&directory)?, name, relative_path, occupied_names, format, audiobook_track_titles };
        transaction.commit()?;
        Ok(Some(book))
    }

    /// Covers the server holds.
    pub fn record_server_covers(&self, hashes: &[BookId]) -> Result<(), DatabaseError> {
        self.record_cover_presence(hashes, &[])
    }

    /// Present and missing hashes from one validated response, written atomically.
    pub fn record_cover_presence(&self, present: &[BookId], missing: &[BookId]) -> Result<(), DatabaseError> {
        let present = serde_json::to_string(present)?;
        let missing = serde_json::to_string(missing)?;
        self.write(|transaction| {
            // One statement per set keeps SQL preparation and Rust/SQLite calls
            // independent of response size. Unchanged facts produce no writes.
            transaction.record_cover_presence_present(present.as_str())?;
            transaction.record_cover_presence_missing(missing.as_str())?;
            Ok(())
        })
    }

    /// One cover download batch: covers now ready here, the ones among them
    /// that came from the server, and covers the server does not have.
    pub fn complete_cover_downloads(&self, ready: &[BookId], received: &[BookId], missing: &[BookId]) -> Result<(), DatabaseError> {
        let ready = serde_json::to_string(ready)?;
        let received = serde_json::to_string(received)?;
        let missing = serde_json::to_string(missing)?;
        self.write(|transaction| {
            transaction.record_cover_presence_present(received.as_str())?;
            transaction.complete_cover_downloads_ready(ready.as_str())?;
            transaction.record_cover_presence_missing(missing.as_str())?;
            Ok(())
        })
    }
}

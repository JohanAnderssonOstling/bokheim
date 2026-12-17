//! Reading-position register.

use crate::CommittedChange;
use crate::books::toc::TocSql;
use crate::query_methods::{first_column, query_last};
use crate::sync::apply::registers::{canonical_value, record_local};
use crate::{Database, DatabaseError};
use content_address::BookId;
use include_sqlite_sql::include_sql;
use library_replica::{LibraryStateEntry, ReadingPositionState};
use sync_common::StateKey;

// ---- reading ----
// The one synchronized reading-position register, shared by every format.

use book_model::{BookLocation, BookTocEntry, ChapterReadStatus, ReadProgress};

impl Database {
    pub fn chapter_read_status(&self, hash: &BookId) -> Result<ChapterReadStatus, DatabaseError> {
        let Some(value) = canonical_value(&self.connection, "chapter_read_status", &StateKey::Book(*hash), "")? else { return Ok(ChapterReadStatus::default()) };
        match value {
            LibraryStateEntry::ChapterReadStatus { value, .. } => Ok(value),
            _ => Err(DatabaseError::from("invalid chapter read-status register")),
        }
    }

    pub fn book_toc(&self, hash: &BookId) -> Result<Vec<BookTocEntry>, DatabaseError> {
        let toc = first_column::<Vec<u8>>(|read| self.connection.book_toc_select(hash, read))?.unwrap_or_default();
        if toc.is_empty() { Ok(Vec::new()) } else { crate::stored_document::decode(&toc) }
    }

    pub fn reset_read_status(&self, hash: &BookId) -> Result<bool, DatabaseError> {
        self.write(|transaction| {
            let mut status = self.chapter_read_status(hash)?;
            let previous = status.clone();
            status.reset();
            if status == previous {
                return Ok(false);
            }
            record_local(transaction, LibraryStateEntry::ChapterReadStatus { book_id: *hash, value: status })?;
            Ok(true)
        })
    }

    /// Marks the whole book read — at 100%, every chapter read — or unread: at
    /// 0%, no chapter read. Where the reader left off stays where it is; only a
    /// book never opened is given a place, its start, to be read at. Returns
    /// whether anything changed, so its owner can schedule publication.
    pub fn set_book_read(&self, hash: &BookId, read: bool) -> Result<bool, DatabaseError> {
        let format = self.book_format(hash)?.ok_or_else(|| DatabaseError::from("book is not in the library"))?;
        self.write(|transaction| {
            let previous_chapters = self.chapter_read_status(hash)?;
            let (previous_position, previous) = self.stored_reading_state(hash)?;
            let previous = previous.unwrap_or(ReadProgress::ZERO);
            let mut chapters = ChapterReadStatus::default();
            chapters.mark_all(&self.book_toc(hash)?, read);
            let chapters_changed = previous_chapters != chapters;
            let progress = if read { ReadProgress::COMPLETE } else { ReadProgress::ZERO };
            // An unopened book is unread already; it gets no position for it.
            let position_changed = (read || previous_position.is_some()) && (previous_position.is_none() || previous != progress);
            if chapters_changed {
                record_local(transaction, LibraryStateEntry::ChapterReadStatus { book_id: *hash, value: chapters })?;
            }
            if position_changed {
                let position = previous_position.unwrap_or_else(|| BookLocation::start(format));
                record_local(transaction, LibraryStateEntry::ReadingPosition { book_id: *hash, value: ReadingPositionState { location: position, progress } })?;
            }
            if position_changed || chapters_changed {
                transaction.changed(CommittedChange::Contents);
            }
            Ok(position_changed || chapters_changed)
        })
    }

    fn stored_reading_state(&self, hash: &BookId) -> Result<(Option<BookLocation>, Option<ReadProgress>), DatabaseError> {
        let state: (Option<Vec<u8>>, Option<f32>) = query_last(|read| self.connection.reading_state(hash, read), |row| Ok((row.get(0)?, row.get(1)?)))?.unwrap_or_default();
        Ok((state.0.as_deref().map(crate::stored_document::decode).transpose()?, state.1.map(ReadProgress::new).transpose()?))
    }

    pub fn reading_position(&self, hash: &BookId) -> Result<Option<BookLocation>, DatabaseError> {
        let raw = first_column::<Option<Vec<u8>>>(|read| self.connection.reading_state(hash, read))?.flatten();
        raw.as_deref().map(crate::stored_document::decode).transpose()
    }

    pub fn audiobook_reading_position(&self, hash: &BookId) -> Result<Option<u64>, DatabaseError> {
        Ok(self.reading_position(hash)?.and_then(|position| position.audiobook_position()))
    }

    /// Stores the canonical reading position and, when given, the navigation
    /// entry the reader resolved it to. Both writes happen inline in one
    /// transaction; `entry` travels with the position because that is when it
    /// changes, and is stored locally rather than synchronized. Returns whether
    /// the synchronized position changed, so its owner can schedule publication.
    pub fn update_reading_position(&self, hash: &BookId, position: &BookLocation, progress: Option<f32>, entry: Option<&BookLocation>) -> Result<bool, DatabaseError> {
        position.validate()?;
        let progress = progress.map(ReadProgress::new).transpose()?;
        let entry = entry.filter(|entry| !entry.is_empty());
        self.write(|transaction| {
            let previous_chapters = self.chapter_read_status(hash)?;
            let (previous_position, previous) = self.stored_reading_state(hash)?;
            let progress = progress.or(previous).unwrap_or(ReadProgress::ZERO);
            let mut chapters = previous_chapters.clone();
            let entries = self.book_toc(hash)?;
            chapters.update_position(&entries, position, entry, progress == ReadProgress::COMPLETE);
            let chapters_changed = previous_chapters != chapters;
            let changed = previous_position.as_ref() != Some(position) || previous.unwrap_or(ReadProgress::ZERO) != progress || chapters_changed;
            if chapters_changed {
                record_local(transaction, LibraryStateEntry::ChapterReadStatus { book_id: *hash, value: chapters })?;
            }
            record_local(transaction, LibraryStateEntry::ReadingPosition { book_id: *hash, value: ReadingPositionState { location: position.clone(), progress } })?;
            if let Some(entry) = entry {
                transaction.reading_set_toc_entry(hash, &crate::stored_document::encode(entry)?, |_| Ok(()))?;
            }
            Ok(changed)
        })
    }
}

include_sql!("src/books/sql/reading.sql");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_fixtures::FixturesSql;
    use book_model::{BookFormat, EpubCfi};

    #[test]
    fn reading_updates_retain_omitted_progress_and_identify_unchanged_positions() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let hash = BookId::from_bytes([7; 32]);
        assert!(db.reading_position(&hash).unwrap().is_none());
        db.connection.fixtures_insert_book_7(&hash).unwrap();
        assert!(db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap()), Some(70.0), None).unwrap());
        assert!(db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), None, None).unwrap());
        let stored: (Vec<u8>, f32) = db.connection.fixtures_read_book_read_pos_read_progress(&hash, |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(crate::stored_document::decode::<BookLocation>(&stored.0).unwrap(), BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()));
        assert_eq!(stored.1, 70.0);
        assert!(!db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), None, None).unwrap());
        assert!(!db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), None, Some(&"Chapter 1".into())).unwrap());
        assert!(db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), Some(0.0), None).unwrap());
        assert!(!db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), None, None).unwrap());
    }

    #[test]
    fn marking_read_preserves_resume_positions_and_initializes_unopened_books() {
        for previous in [None, Some(BookLocation::Epub(EpubCfi::parse("epubcfi(/6/8)").unwrap()))] {
            let db = Database::open(":memory:").unwrap();
            db.initialize_library().unwrap();
            let hash = BookId::from_bytes([7; 32]);
            db.connection.fixtures_insert_book_7(&hash).unwrap();
            let raw = previous.as_ref().map(crate::stored_document::encode).transpose().unwrap();
            db.connection.execute("UPDATE book SET format=?1,read_pos=?2,read_progress=NULL WHERE content_hash=?3", (BookFormat::Epub as i64, raw, hash)).unwrap();
            assert_eq!(db.reading_position(&hash).unwrap(), previous);
            assert!(!db.set_book_read(&hash, false).unwrap());
            assert_eq!(db.reading_position(&hash).unwrap(), previous);
            assert!(db.set_book_read(&hash, true).unwrap());
            let resume = previous.unwrap_or_else(|| BookLocation::start(BookFormat::Epub));
            assert_eq!(db.reading_position(&hash).unwrap(), Some(resume.clone()));
            assert!(!db.set_book_read(&hash, true).unwrap());
            assert!(db.set_book_read(&hash, false).unwrap());
            assert_eq!(db.reading_position(&hash).unwrap(), Some(resume));
            assert!(!db.set_book_read(&hash, false).unwrap());
            assert_eq!(db.connection.fixtures_read_book_read_pos_read_progress(&hash, |row| row.get::<_, f32>(1)).unwrap(), 0.0);
        }
    }

    #[test]
    fn hidden_resume_positions_retain_progress_and_position_reads_ignore_unused_progress() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let hash = BookId::from_bytes([7; 32]);
        db.connection.fixtures_insert_book_7(&hash).unwrap();
        db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/2)").unwrap()), Some(65.0), None).unwrap();
        db.connection.execute("UPDATE book SET deleted_at=1 WHERE content_hash=?1", [hash]).unwrap();
        assert!(db.reading_position(&hash).unwrap().is_none());
        db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap()), None, None).unwrap();
        assert!(db.reading_position(&hash).unwrap().is_none());
        assert_eq!(db.connection.fixtures_read_book_read_pos_read_progress(&hash, |row| row.get::<_, f32>(1)).unwrap(), 65.0);
        db.connection.execute("UPDATE book SET deleted_at=NULL,read_progress='unreadable' WHERE content_hash=?1", [hash]).unwrap();
        assert_eq!(db.reading_position(&hash).unwrap(), Some(BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap())));
        assert!(db.update_reading_position(&hash, &BookLocation::Epub(EpubCfi::parse("epubcfi(/6/6)").unwrap()), None, None).is_err());
        assert_eq!(db.reading_position(&hash).unwrap(), Some(BookLocation::Epub(EpubCfi::parse("epubcfi(/6/4)").unwrap())));
    }

    #[test]
    fn chapter_read_status_survives_reopen_and_reset_preserves_the_resume_position() {
        let path = std::env::temp_dir().join(format!("chapter-read-{}.sqlite", uuid::Uuid::new_v4()));
        let hash = BookId::from_bytes([7; 32]);
        let toc: Vec<_> = (0..5).map(|index| BookTocEntry { title: format!("Chapter {index}"), target: BookLocation::Audiobook(index * 1000), children: vec![] }).collect();
        {
            let db = Database::open(&path).unwrap();
            db.initialize_library().unwrap();
            db.connection.fixtures_insert_book_7(&hash).unwrap();
            db.connection.navigation_upsert(&hash, 5, &crate::stored_document::encode(&toc).unwrap(), Some(5000), None).unwrap();
            db.update_reading_position(&hash, &BookLocation::Audiobook(2500), Some(50.0), None).unwrap();
            assert!(db.chapter_read_status(&hash).unwrap().completed.is_empty());
            db.update_reading_position(&hash, &BookLocation::Audiobook(4000), Some(80.0), None).unwrap();
            assert_eq!(db.chapter_read_status(&hash).unwrap().completed.into_iter().collect::<Vec<_>>(), [toc[2].target.clone()]);
        }
        {
            let db = Database::open(&path).unwrap();
            assert!(db.chapter_read_status(&hash).unwrap().completed.contains(&toc[2].target));
            let position = db.reading_position(&hash).unwrap();
            assert!(db.reset_read_status(&hash).unwrap());
            assert_eq!(db.reading_position(&hash).unwrap(), position);
            db.update_reading_position(&hash, position.as_ref().unwrap(), Some(80.0), None).unwrap();
            assert!(db.chapter_read_status(&hash).unwrap().completed.is_empty());
            db.update_reading_position(&hash, &BookLocation::Audiobook(5000), Some(100.0), None).unwrap();
            assert_eq!(db.chapter_read_status(&hash).unwrap().completed.into_iter().collect::<Vec<_>>(), [toc[4].target.clone()]);
        }
        std::fs::remove_file(path).unwrap();
    }
}

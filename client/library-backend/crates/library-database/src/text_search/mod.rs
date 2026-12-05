//! Disposable, device-local content search. Canonical book text stays in its file.
mod fts;
use crate::{Database, DatabaseError, browse::options::BrowseOptions, stored_document};
use book_model::{BookFormat, BookTextIndex, BookTextLocation};
use content_address::BookId;
use library_model::{BookTextMatchPage, FINISHED_PROGRESS_THRESHOLD, NotebookSort};
use rusqlite::{OptionalExtension, params};

pub struct TextIndexBook {
    pub book: BookId,
    pub format: BookFormat,
    pub revision: String,
}

/// Owned preparation for one visible window of a book's search matches.
pub struct TextMatchPage {
    pub format: BookFormat,
    pub revision: String,
    pub locations: Vec<BookTextLocation>,
    pub page: BookTextMatchPage,
}

const SOURCE: &str = "SELECT b.row_id,b.content_hash,b.format,
    'v2:' || b.format || ':' || COALESCE((SELECT group_concat(value,':') FROM (SELECT DISTINCT hex(byte_hash) AS value FROM local_file_content WHERE book_id=b.content_hash ORDER BY value)),
    (SELECT hex(canonical_hash) FROM book_content WHERE book_id=b.content_hash),hex(b.content_hash)) AS revision
    FROM book b JOIN library_book_presence p ON p.book_row_id=b.row_id
    WHERE p.downloaded=1 AND b.deleted_at IS NULL AND b.format IN (1,2,4,32)";

impl Database {
    fn text_index_installed(&self) -> Result<bool, DatabaseError> {
        Ok(self.connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='book_text_state')", [], |row| row.get(0))?)
    }

    pub(crate) fn text_index_revision(&self) -> Result<i64, DatabaseError> {
        Ok(if self.text_index_installed()? { self.connection.query_row("SELECT revision FROM book_text_revision WHERE singleton=1", [], |row| row.get(0))? } else { 0 })
    }

    /// Create the index if needed, prune stale entries, and choose books within an optional scope.
    pub fn prepare_text_index(&self, scope: Option<&[BookId]>) -> Result<Vec<TextIndexBook>, DatabaseError> {
        if scope.is_some_and(<[BookId]>::is_empty) {
            return Ok(Vec::new());
        }
        if !self.text_index_installed()? {
            self.write(|tx| {
                tx.execute_batch(include_str!("schema.sql"))?;
                Ok(())
            })?;
            self.browse_results.replace(Default::default());
        }
        self.prune_text_index(scope)?;
        let scope = scope.map(serde_json::to_string).transpose()?;
        let sql = format!(
            "WITH sources AS ({SOURCE}) SELECT content_hash,format,revision FROM sources s
            WHERE (?1 IS NULL OR content_hash IN (SELECT unhex(value) FROM json_each(?1))) AND NOT EXISTS(SELECT 1 FROM book_text_state i WHERE i.row_id=s.row_id AND i.revision=s.revision) ORDER BY row_id"
        );
        Ok(self
            .connection
            .prepare(&sql)?
            .query_map([scope], |row| {
                let code: i64 = row.get(1)?;
                Ok(TextIndexBook { book: row.get(0)?, format: BookFormat::from_code(code).ok_or(rusqlite::Error::InvalidQuery)?, revision: row.get(2)? })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn prune_text_index(&self, scope: Option<&[BookId]>) -> Result<(), DatabaseError> {
        if !self.text_index_installed()? {
            return Ok(());
        }
        let scope = scope.map(serde_json::to_string).transpose()?;
        self.write(|tx| {
            tx.execute(
                &format!(
                    "WITH sources AS ({SOURCE}) DELETE FROM book_text_state
                    WHERE (?1 IS NULL OR row_id IN (SELECT row_id FROM book WHERE content_hash IN (SELECT unhex(value) FROM json_each(?1))))
                    AND NOT EXISTS(SELECT 1 FROM sources s WHERE s.row_id=book_text_state.row_id AND s.revision=book_text_state.revision)"
                ),
                [scope],
            )?;
            Ok(())
        })
    }

    pub fn remove_text_match(&self, book: BookId, revision: &str) -> Result<(), DatabaseError> {
        if !self.text_index_installed()? {
            return Ok(());
        }
        self.write(|tx| {
            tx.execute("DELETE FROM book_text_state WHERE row_id=(SELECT row_id FROM book WHERE content_hash=?1) AND revision=?2", params![book, revision])?;
            Ok(())
        })
    }

    pub fn store_book_text(&self, book: TextIndexBook, index: BookTextIndex) -> Result<(), DatabaseError> {
        let checkpoints = stored_document::encode(&index.checkpoints)?;
        self.write(|tx| {
            // Recheck the source under the writer lock; stale extraction is skipped.
            let row = tx.query_row(&format!("SELECT row_id FROM ({SOURCE}) WHERE content_hash=?1 AND revision=?2 AND format=?3"), params![book.book, book.revision, book.format as i64], |row| row.get::<_, i64>(0)).optional()?;
            let Some(row) = row else { return Ok(()) };
            tx.execute("DELETE FROM book_text_state WHERE row_id=?1", [row])?;
            tx.execute("INSERT INTO book_text(rowid,body) VALUES(?1,?2)", params![row, index.text])?;
            tx.execute("INSERT INTO book_text_state VALUES(?1,?2,?3)", params![row, book.revision, checkpoints])?;
            Ok(())
        })
    }

    pub(crate) fn text_search_ids(&self, options: &BrowseOptions, sort: NotebookSort) -> Result<Vec<(i64, Box<[u32]>)>, DatabaseError> {
        if options.search.trim().chars().take(3).count() < 3 || !self.text_index_installed()? {
            return Ok(Vec::new());
        }
        let tokens = fts::tokens(&self.connection, &options.search)?;
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        // Quote every normalized token; users never supply FTS operators.
        // The final word is a prefix, while preceding words remain exact and adjacent.
        let phrase = tokens.iter().map(|token| format!("\"{}\"", token.replace('"', "\"\""))).collect::<Vec<_>>().join(" + ") + "*";
        let order = if sort == NotebookSort::BookName { "b.search_title,b.row_id" } else { "b.added_at DESC,b.row_id" };
        let sql = format!(
            "SELECT b.row_id,book_matches(book_text) FROM book_text
            JOIN book b ON b.row_id=book_text.rowid
            JOIN book_text_state state ON state.row_id=b.row_id
            JOIN ({SOURCE}) current_source ON current_source.row_id=b.row_id AND current_source.revision=state.revision
            WHERE book_text MATCH ?1 AND (?2=0 OR (b.format & ?2)!=0)
              AND (?3='' OR EXISTS(SELECT 1 FROM book_language language WHERE language.book_row_id=b.row_id AND instr(?3,','||language.language||',')>0))
              AND (?4=0 OR COALESCE(b.read_progress,0)<?5)
            ORDER BY {order}"
        );
        Ok(self
            .connection
            .prepare(&sql)?
            .query_map(params![phrase, options.file_types, options.languages, options.hide_finished, f64::from(FINISHED_PROGRESS_THRESHOLD)], |row| {
                let bytes = row.get::<_, Vec<u8>>(1)?;
                let offsets = bytes.chunks_exact(4).map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).collect();
                Ok((row.get(0)?, offsets))
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }
}

pub(crate) fn register(connection: &rusqlite::Connection) -> rusqlite::Result<()> {
    fts::register(connection)
}

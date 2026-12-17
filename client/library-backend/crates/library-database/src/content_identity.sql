-- Book identity is stable. Only the first uploaded byte revision is portable;
-- local revisions and historical aliases never enter the synchronization log.
CREATE TABLE IF NOT EXISTS book_content(
    book_id BLOB PRIMARY KEY REFERENCES book(content_hash) ON DELETE CASCADE,
    canonical_hash BLOB NOT NULL CHECK(length(canonical_hash)=32),
    size_bytes INTEGER CHECK(size_bytes>0)
) STRICT;
CREATE TABLE IF NOT EXISTS local_content_alias(
    byte_hash BLOB NOT NULL CHECK(length(byte_hash)=32),
    book_id BLOB NOT NULL,
    PRIMARY KEY(byte_hash,book_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS local_content_alias_book ON local_content_alias(book_id);
CREATE TABLE IF NOT EXISTS local_file_content(
    book_id BLOB NOT NULL,
    dir_id TEXT NOT NULL,
    byte_hash BLOB NOT NULL CHECK(length(byte_hash)=32),
    PRIMARY KEY(book_id,dir_id),
    FOREIGN KEY(book_id) REFERENCES book(content_hash) ON DELETE CASCADE,
    FOREIGN KEY(dir_id) REFERENCES dir(id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- Device-local evidence for unchanged external files. Never synchronized.

-- Reuse PDF reader data only for an unambiguous, unchanged byte revision.
CREATE VIEW reusable_pdf_reader AS
SELECT a.byte_hash,b.content_hash AS book_id,p.metadata,b.toc_json
FROM local_content_alias a JOIN book b ON b.content_hash=a.book_id AND b.deleted_at IS NULL
JOIN pdf_reader_metadata p ON p.content_hash=b.content_hash
LEFT JOIN book_content c ON c.book_id=b.content_hash
WHERE NOT EXISTS(SELECT 1 FROM local_content_alias other JOIN book live ON live.content_hash=other.book_id
                 WHERE other.byte_hash=a.byte_hash AND other.book_id!=a.book_id AND live.deleted_at IS NULL)
  AND (c.canonical_hash=a.byte_hash OR (c.book_id IS NULL AND
       NOT EXISTS(SELECT 1 FROM local_content_alias other WHERE other.book_id=a.book_id AND other.byte_hash!=a.byte_hash)));

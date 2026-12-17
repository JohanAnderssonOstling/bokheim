-- name: schema_assets_tables &
-- Device-local transfer and cover state, one row per book. None of it is
-- replicated. A book without a row has every value at its default. Writers
-- upsert from `book`, so a row exists only for a book this device knows.
CREATE TABLE IF NOT EXISTS book_transfer(
    content_hash BLOB PRIMARY KEY NOT NULL REFERENCES book(content_hash) ON DELETE CASCADE,
    -- What the server holds: the book's bytes and its cover.
    server_has_book INTEGER NOT NULL DEFAULT 0 CHECK(server_has_book IN (0,1)),
    server_has_cover INTEGER NOT NULL DEFAULT 0 CHECK(server_has_cover IN (0,1)),
    -- Local bytes waiting to be uploaded. `upload_id` changes whenever the
    -- upload is queued again. Eligibility is derived from current file work.
    upload_id INTEGER,
    upload_size INTEGER CHECK(upload_size > 0),
    upload_checksum BLOB CHECK(upload_checksum IS NULL OR length(upload_checksum)=32),
    -- Local generation, provider lookup, or the completed cover result.
    cover_state TEXT CHECK(cover_state IN ('pending', 'lookup', 'ready', 'no_cover')),
    enrichment_retry_at INTEGER
) STRICT;

CREATE INDEX IF NOT EXISTS book_transfer_upload_page ON book_transfer(upload_id) WHERE upload_id IS NOT NULL;

-- Upload identities are never reused, including after a completed upload.
CREATE TRIGGER upload_sequence_insert AFTER INSERT ON book_transfer BEGIN
    UPDATE sync_metadata SET upload_seq=NEW.upload_id WHERE singleton=1 AND upload_seq<NEW.upload_id;
END;
CREATE TRIGGER upload_sequence_update AFTER UPDATE OF upload_id ON book_transfer BEGIN
    UPDATE sync_metadata SET upload_seq=NEW.upload_id WHERE singleton=1 AND upload_seq<NEW.upload_id;
END;

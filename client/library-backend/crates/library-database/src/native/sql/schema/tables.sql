-- name: schema_native_tables &
-- Device-local physical projections and ingestion output. None of this is replicated.
CREATE TABLE IF NOT EXISTS local_file_projection(
        content_hash BLOB NOT NULL, dir_id TEXT NOT NULL, relative_path TEXT NOT NULL,
        physical_size_bytes INTEGER CHECK(physical_size_bytes IS NULL OR physical_size_bytes>=0),
        PRIMARY KEY(content_hash,dir_id)
    );

-- Library files that could not be imported. A scan inspects one again only
-- after its fingerprint changes; a complete scan replaces the list.
CREATE TABLE IF NOT EXISTS local_file_failure(
    relative_path TEXT PRIMARY KEY NOT NULL,
    fingerprint BLOB NOT NULL CHECK(length(fingerprint)=8),
    reason INTEGER NOT NULL CHECK(reason IN (0,1))
) STRICT;

CREATE TABLE IF NOT EXISTS local_directory_projection(
        dir_id TEXT PRIMARY KEY,relative_path TEXT NOT NULL
    );

-- Desired removal of local bytes. Paths remain in the physical projection
-- until cleanup succeeds. Rows survive logical book purge and process exit.
CREATE TABLE IF NOT EXISTS local_book_cleanup(
    content_hash BLOB PRIMARY KEY NOT NULL, purge INTEGER NOT NULL CHECK(purge IN (0,1))
) STRICT;

CREATE TABLE IF NOT EXISTS pdf_reader_metadata (
        content_hash BLOB PRIMARY KEY NOT NULL REFERENCES book(content_hash) ON DELETE CASCADE,
        metadata BLOB NOT NULL
    );

-- name: schema_native_tables &
-- Device-local physical projections and ingestion output. None of this is replicated.
CREATE TABLE IF NOT EXISTS local_file_projection(
        content_hash BLOB NOT NULL, dir_id TEXT NOT NULL, relative_path TEXT NOT NULL,
        physical_size_bytes INTEGER CHECK(physical_size_bytes IS NULL OR physical_size_bytes>=0),
        PRIMARY KEY(content_hash,dir_id)
    );

CREATE TABLE IF NOT EXISTS local_directory_projection(
        dir_id TEXT PRIMARY KEY,relative_path TEXT NOT NULL
    );

-- Device-local book state. Each writer updates only the fields it owns.
CREATE TABLE IF NOT EXISTS book_local_state(
        content_hash BLOB PRIMARY KEY NOT NULL REFERENCES book(content_hash) ON DELETE CASCADE,
        inspection_format INTEGER,
        inspection_version INTEGER,
        -- Playback narrator projected from the canonical recording evidence.
        narrator TEXT,
        -- The navigation target resolved by the reader when saving position.
        reading_target BLOB,
        CHECK((inspection_format IS NULL) = (inspection_version IS NULL))
    ) STRICT;

CREATE TABLE IF NOT EXISTS pdf_reader_metadata (
        content_hash BLOB PRIMARY KEY NOT NULL REFERENCES book(content_hash) ON DELETE CASCADE,
        metadata BLOB NOT NULL
    );

-- Device-local values for this library; initialized as one singleton row.
CREATE TABLE IF NOT EXISTS library_local_state(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    scan_state TEXT NOT NULL DEFAULT 'idle' CHECK(scan_state IN ('idle','pending','failed')),
    taxonomy_revision TEXT
) STRICT;

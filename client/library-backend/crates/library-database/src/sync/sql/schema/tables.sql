    read_pos        BLOB                DEFAULT NULL,
    read_progress   REAL                DEFAULT 0,
    -- When the reading position last changed, on any device' || ':' || ' the time of its
    -- synchronized register. NULL for a book never opened.
    read_at         INTEGER,
    added_at        INTEGER,
    deleted_at      INTEGER,
    trash_origin_dir_id TEXT,
    -- Navigation belongs to this immutable file identity and is read as a
    -- whole tree. NULL means no navigation document; [] records inspected
    -- files with no entries. Playback facts belong to the same document.
    entry_count     INTEGER check(entry_count >= 0),
    -- Historical column names/affinity; new projections store binary BLOBs.
    -- SQLite accepts both BLOBs and the JSON TEXT retained by older caches.
    toc_json        TEXT,
    tracks_json     TEXT,
    -- Device-local fields. Projection updates preserve inspection and reader state.
    inspection_format INTEGER,
    inspection_version INTEGER,
    narrator        TEXT,
    reading_target  BLOB,
    -- Unverified source hint. Only confirmed server content becomes canonical.
    origin_checksum BLOB CHECK(origin_checksum IS NULL OR length(origin_checksum)=32),
    check((inspection_format IS NULL) = (inspection_version IS NULL)),
    check((toc_json IS NULL) = (entry_count IS NULL)),
    check(toc_json IS NOT NULL OR (duration_ms IS NULL AND tracks_json IS NULL))
);

create table if not exists book_subject(
    book_row_id         INTEGER not null references book(row_id) on delete cascade,
    position        INTEGER not null check(position >= 0),
    name            TEXT not null,
    source          TEXT not null,
    authority       TEXT,
    code            TEXT,
    primary key(book_row_id, position)
);

-- Curated subjects and navigation live in the attached read-only taxonomy.
-- Library storage contains book assignments and their evidence only.
create table if not exists book_unified_concept_evidence(
    book_row_id      INTEGER not null,
    concept_id INTEGER not null,
    subject_position INTEGER not null,
    source_system_id TEXT not null,
    source_code      TEXT not null,
    primary key(book_row_id,concept_id,subject_position,source_system_id,source_code),
    foreign key(book_row_id,concept_id) references book_unified_concept(book_row_id,concept_id) on delete cascade
);

-- Local bookkeeping for explicit external enrichment. Provider vocabularies
-- are never cached here; this records only whether one book was attempted.

-- Canonical description storage, kept off the frequently read book row.
CREATE TABLE IF NOT EXISTS book_description(
    book_row_id INTEGER PRIMARY KEY REFERENCES book(row_id) ON DELETE CASCADE,
    description ANY NOT NULL CHECK(typeof(description) IN('text','blob'))
) STRICT;

-- Durable synchronization outbox, winning versions, and replica metadata.
-- Each entry contains the admitted body and version. They stay unchanged until
-- a new queue generation replaces the entry or its sequence is acknowledged.
create table if not exists sync_outbox(
    replica_seq INTEGER PRIMARY KEY,
    state_kind TEXT NOT NULL,
    state_key BLOB NOT NULL,
    state_subkey TEXT NOT NULL DEFAULT '',
    body BLOB NOT NULL,
    changed_at INTEGER NOT NULL,
    winning_conflict_rank INTEGER NOT NULL,
    winning_replica_id TEXT NOT NULL,
    winning_replica_seq INTEGER NOT NULL,
    UNIQUE(state_kind,state_key,state_subkey)
);

-- Canonical winning mutable registers. Domain tables are disposable projections.
create table if not exists sync_state_version(
    state_kind      TEXT not null,
    state_key       BLOB not null,
    state_subkey    TEXT not null default '',
    changed_at      INTEGER not null,
    conflict_rank   INTEGER not null check(conflict_rank in (0, 1, 2)),
    replica_id      TEXT not null,
    replica_seq     INTEGER not null,
    body BLOB,
    book_key BLOB,
    primary key(state_kind, state_key, state_subkey)
);

-- Local library metadata lives in one singleton row with one explicit column per
-- value. There is intentionally no key/value pair: every durable value must
-- be declared here so its storage type is visible in the schema.
create table if not exists sync_metadata(
    singleton                   INTEGER primary key check(singleton = 1),
    replica_id                  TEXT,
    pull_generation             TEXT,
    last_successful_sync_at     INTEGER check(last_successful_sync_at is null or last_successful_sync_at >= 0),
    last_pull_lifecycle_seq         INTEGER check(last_pull_lifecycle_seq is null or last_pull_lifecycle_seq >= 0),
    last_pull_field_seq       INTEGER check(last_pull_field_seq is null or last_pull_field_seq >= 0),
    cursor_recovery_pending     INTEGER check(cursor_recovery_pending is null or cursor_recovery_pending in (0, 1)),
    scan_seq                    INTEGER not null default 0 check(scan_seq >= 0),
    replica_seq                 INTEGER NOT NULL DEFAULT 0,
    upload_seq                  INTEGER NOT NULL DEFAULT 0 CHECK(typeof(upload_seq)='integer' AND upload_seq>=0),
    cloud_storage_enabled       INTEGER check(cloud_storage_enabled is null or cloud_storage_enabled in (0, 1)),
    server_library_created      TEXT,
    taxonomy_revision           TEXT
);

-- name: schema_annotations_tables &
-- Annotations.
create table if not exists annotation(
    id              TEXT primary key,
    book_row_id         INTEGER not null references book(row_id) on delete cascade,
    is_bookmark     INTEGER NOT NULL CHECK(is_bookmark IN (0,1)),
    toc_ordinal     INTEGER,
    progress        REAL,
    body            BLOB not null,
    search_text     TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    library_recurrence INTEGER NOT NULL CHECK(library_recurrence IN (0,1)),
    modified_at     INTEGER not null,
    deleted_at      INTEGER,
    check(toc_ordinal IS NULL OR toc_ordinal >= 0)
);

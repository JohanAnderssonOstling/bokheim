-- name: schema_sync_index &
create index if not exists idx_book_language_value on book_language(language, book_row_id);

create index if not exists idx_book_contributor_identity on book_contributor(author_identity_id, book_row_id);

create index if not exists idx_book_subject_name on book_subject(name, book_row_id);

create index if not exists idx_book_subject_authority on book_subject(authority, book_row_id);


create index if not exists idx_book_unified_concept_concept on book_unified_concept(concept_id,book_row_id);

create index if not exists idx_author_identity_provisional
on author_identity(is_provisional);

CREATE INDEX IF NOT EXISTS sync_state_book ON sync_state_version(book_key);

-- Cover the Home shelf order and completion check without sorting the library.
CREATE INDEX IF NOT EXISTS idx_book_recently_read
ON book(read_at DESC, search_title, title, content_hash, read_progress)
WHERE read_at IS NOT NULL AND deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_book_recently_added
ON book(COALESCE(added_at, 0) DESC, LOWER(COALESCE(title, '')), content_hash)
WHERE deleted_at IS NULL;

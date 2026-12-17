-- The one synchronized reading-position register, shared by every format.

-- name: reading_state?
-- param: content_hash: &BookId
-- Hidden books expose no resume position, but retain progress for edits.
SELECT CASE WHEN deleted_at IS NULL THEN read_pos END, read_progress
FROM book WHERE content_hash = :content_hash;

-- name: reading_set_toc_entry ->
-- param: content_hash: &BookId
-- param: target: &[u8]
UPDATE book SET reading_target=:target WHERE content_hash=:content_hash RETURNING row_id;

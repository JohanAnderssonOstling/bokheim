-- Local thumbnail work.

-- name: thumbnail_local_format?
-- param: content_hash: &BookId
SELECT b.format
FROM book b
WHERE b.content_hash = :content_hash
  AND b.deleted_at IS NULL
  AND EXISTS(
    SELECT 1 FROM book_dir bd JOIN dir d ON d.id = bd.dir_id
    WHERE bd.book_row_id = b.row_id AND bd.deleted_at IS NULL AND d.deleted_at IS NULL
  );

-- name: thumbnail_has_remote ->
-- param: content_hash: &BookId
SELECT EXISTS(SELECT 1 FROM book_transfer WHERE content_hash = :content_hash AND server_has_cover);

-- name: thumbnail_remote_presence_candidates?
-- param: after: Option<&BookId>
-- param: scope: Option<&str>
SELECT b.content_hash FROM book b
WHERE b.content_hash > COALESCE(:after,X'') AND b.deleted_at IS NULL
  AND (:scope IS NULL OR b.content_hash IN (SELECT unhex(value) FROM json_each(:scope)))
  AND EXISTS(
    SELECT 1 FROM book_dir bd JOIN dir d ON d.id = bd.dir_id
    WHERE bd.book_row_id = b.row_id AND bd.deleted_at IS NULL AND d.deleted_at IS NULL
  )
ORDER BY b.content_hash LIMIT 512;

-- name: thumbnail_set_result!
-- param: content_hash: &BookId
-- param: state: &str
INSERT INTO book_transfer(content_hash, cover_state) SELECT content_hash, :state FROM book WHERE content_hash = :content_hash
ON CONFLICT(content_hash) DO UPDATE SET cover_state = excluded.cover_state;

-- name: thumbnail_complete_if_current!
-- param: content_hash: &BookId
-- param: expected: Option<&str>
INSERT INTO book_transfer(content_hash,cover_state)
SELECT content_hash,'ready' FROM book
WHERE content_hash=:content_hash
  AND (SELECT cover_state FROM book_transfer WHERE content_hash=:content_hash) IS :expected
ON CONFLICT(content_hash) DO UPDATE SET cover_state='ready'
WHERE book_transfer.cover_state IS :expected;

-- name: thumbnail_discard!
-- param: content_hash: &BookId
UPDATE book_transfer SET cover_state = NULL WHERE content_hash = :content_hash;

-- name: thumbnail_request_missing!
-- param: content_hash: &BookId
INSERT INTO book_transfer(content_hash, cover_state)
SELECT content_hash, 'pending' FROM book WHERE content_hash = :content_hash AND deleted_at IS NULL
ON CONFLICT(content_hash) DO UPDATE SET cover_state = 'pending'
WHERE cover_state IS NULL OR cover_state = 'ready';

-- name: thumbnail_work_state?
-- param: content_hash: &BookId
SELECT cover_state FROM book_transfer WHERE content_hash = :content_hash AND cover_state IS NOT NULL;

-- name: pending_thumbnail_preparation?
-- param: affected_dirs: &str
SELECT b.content_hash
FROM book b JOIN book_transfer transfer ON transfer.content_hash=b.content_hash
WHERE b.deleted_at IS NULL AND transfer.cover_state='pending'
  AND NOT EXISTS(SELECT 1 FROM book_dir bd WHERE bd.book_row_id=b.row_id AND bd.dir_id IN (SELECT value FROM json_each(:affected_dirs)))
  AND NOT EXISTS(SELECT 1 FROM local_file_projection fp WHERE fp.content_hash=b.content_hash AND fp.dir_id IN (SELECT value FROM json_each(:affected_dirs)))
ORDER BY b.content_hash;

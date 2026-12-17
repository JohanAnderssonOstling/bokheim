-- File facts sent to the metadata server, and its answers.

-- name: facts_metadata_body?
-- param: content_hash: &BookId
SELECT body FROM sync_state_version WHERE state_kind='book_add' AND state_key=:content_hash AND state_subkey='' AND body IS NOT NULL;

-- name: facts_filenames_batch?
-- param: hashes: &str
WITH filenames AS (
    SELECT requested.key AS candidate_index, placement.file_name
    FROM json_each(:hashes) requested
    JOIN book b ON b.content_hash = unhex(requested.value)
    JOIN book_dir placement ON placement.book_row_id = b.row_id AND placement.deleted_at IS NULL
    GROUP BY requested.key, placement.file_name
), ranked AS (
    SELECT candidate_index, file_name,
           ROW_NUMBER() OVER (PARTITION BY candidate_index ORDER BY file_name) AS filename_rank
    FROM filenames
)
SELECT candidate_index, file_name FROM ranked
WHERE filename_rank <= 8
ORDER BY candidate_index, filename_rank;

-- name: facts_candidates?
-- param: now: i64
-- param: after: Option<&BookId>
-- param: scope: Option<&str>
SELECT b.content_hash, b.format, record.body
FROM book b
JOIN sync_state_version record ON record.state_key=b.content_hash AND record.state_kind='book_add' AND record.state_subkey='' AND record.body IS NOT NULL
JOIN book_transfer transfer ON transfer.content_hash=b.content_hash
WHERE b.deleted_at IS NULL AND transfer.enrichment_retry_at <= :now AND b.content_hash>COALESCE(:after,x'')
  AND (:scope IS NULL OR b.content_hash IN (SELECT unhex(value) FROM json_each(:scope)))
ORDER BY b.content_hash LIMIT 256;

-- name: facts_cover_candidates?
-- param: after: Option<&BookId>
-- param: scope: Option<&str>
SELECT b.content_hash
FROM book b
JOIN book_transfer t ON t.content_hash = b.content_hash
WHERE t.cover_state='lookup' AND b.deleted_at IS NULL
  AND b.content_hash>COALESCE(:after,x'')
  AND (:scope IS NULL OR b.content_hash IN (SELECT unhex(value) FROM json_each(:scope)))
  AND EXISTS(SELECT 1 FROM sync_state_version s WHERE s.state_key=b.content_hash AND s.state_subkey='' AND s.state_kind='book_add' AND s.body IS NOT NULL)
ORDER BY b.content_hash LIMIT 256;

-- name: facts_cover_input ->
-- param: hash: &BookId
SELECT b.row_id,record.body FROM book b
JOIN book_transfer transfer ON transfer.content_hash=b.content_hash
LEFT JOIN sync_state_version record ON record.state_key=b.content_hash AND record.state_kind='book_add' AND record.state_subkey=''
WHERE b.content_hash=:hash AND b.deleted_at IS NULL AND transfer.cover_state='lookup';

-- name: facts_complete_cover!
-- param: hash: &BookId
-- param: body: Option<&[u8]>
-- param: has_cover: bool
INSERT INTO book_transfer(content_hash,cover_state)
SELECT b.content_hash,CASE WHEN :has_cover THEN 'ready' ELSE 'no_cover' END
FROM book b
LEFT JOIN sync_state_version record ON record.state_key=b.content_hash AND record.state_kind='book_add' AND record.state_subkey=''
WHERE b.content_hash=:hash AND b.deleted_at IS NULL AND (:has_cover OR record.body IS :body)
ON CONFLICT(content_hash) DO UPDATE SET cover_state=excluded.cover_state
WHERE :has_cover OR book_transfer.cover_state='lookup';

-- Cached audiobook playback metadata: chapters, duration, and recording narrator.

-- name: audiobook_cached_metadata?
-- param: content_hash: &BookId
SELECT b.duration_ms, CAST(b.toc_json AS BLOB), b.format,
       COALESCE(b.title,'Untitled'), b.author, b.narrator,
       CAST(b.tracks_json AS BLOB)
FROM book b
WHERE b.content_hash = :content_hash AND b.duration_ms > 0;

-- name: audiobook_record_narrator!
-- param: content_hash: &BookId
-- param: narrator: &str
UPDATE book SET narrator=:narrator WHERE content_hash=:content_hash AND narrator IS NOT :narrator;

-- name: audiobook_track_index_select?
-- param: content_hash: &BookId
SELECT CAST(tracks_json AS BLOB) FROM book WHERE content_hash=:content_hash AND tracks_json IS NOT NULL;

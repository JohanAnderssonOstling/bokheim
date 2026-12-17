-- name: book_detail_book?
-- param: content_hash: &BookId
SELECT book.row_id,
       CASE WHEN book.duration_ms IS NOT NULL THEN book.entry_count END AS audiobook_chapter_count,
       book.year,book.duration_ms
FROM book
WHERE book.content_hash=:content_hash AND book.deleted_at IS NULL
  AND EXISTS(SELECT 1 FROM book_dir placement
             WHERE placement.book_row_id=book.row_id AND placement.deleted_at IS NULL);

-- name: book_detail_directory?
-- param: content_hash: &BookId
SELECT dir_id FROM book_dir WHERE book_row_id=(SELECT row_id FROM book WHERE content_hash=:content_hash) AND deleted_at IS NULL ORDER BY dir_id LIMIT 1;

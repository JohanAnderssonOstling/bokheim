-- name: recently_read_books?
-- param: limit: i32
-- param: finished_threshold: f64
-- param: finished: bool
-- Each shelf returns its own limit in the index's recency order.
SELECT book.row_id,COALESCE((SELECT downloaded FROM library_book_presence WHERE book_row_id=book.row_id),0)
FROM book
WHERE book.read_at IS NOT NULL AND book.deleted_at IS NULL
  AND (COALESCE(book.read_progress, 0) >= :finished_threshold) = :finished
  AND EXISTS(SELECT 1 FROM book_dir placement
             WHERE placement.book_row_id=book.row_id AND placement.deleted_at IS NULL)
ORDER BY read_at DESC, search_title, title, content_hash
LIMIT :limit;

-- name: recently_added_books?
-- param: limit: i32
SELECT book.row_id,COALESCE((SELECT downloaded FROM library_book_presence WHERE book_row_id=book.row_id),0)
FROM book
WHERE book.deleted_at IS NULL
  AND EXISTS(SELECT 1 FROM book_dir placement
             WHERE placement.book_row_id=book.row_id AND placement.deleted_at IS NULL)
ORDER BY COALESCE(book.added_at, 0) DESC, LOWER(COALESCE(book.title, '')), book.content_hash
LIMIT :limit;

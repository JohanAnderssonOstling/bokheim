-- name: library_book_hashes?
-- Every visible book's hash, to mark catalog books already in the library.
SELECT book.content_hash FROM book
WHERE book.deleted_at IS NULL
  AND EXISTS(SELECT 1 FROM book_dir placement
             WHERE placement.book_row_id=book.row_id AND placement.deleted_at IS NULL);

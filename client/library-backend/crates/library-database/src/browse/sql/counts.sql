-- name: count_all_books ->
-- Counts only books with a live placement, matching what the carousels display.
SELECT COUNT(*) FROM book
WHERE deleted_at IS NULL
  AND EXISTS(SELECT 1 FROM book_dir placement
             WHERE placement.book_row_id=book.row_id AND placement.deleted_at IS NULL);

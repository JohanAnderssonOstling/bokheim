-- name: schema_annotations_index &
create index if not exists idx_annotation_book on annotation(book_row_id, deleted_at, toc_ordinal, progress);
create index if not exists idx_annotation_notebook_recent on annotation(book_row_id, created_at DESC, id)
where deleted_at IS NULL AND is_bookmark=0;
create index if not exists idx_annotation_notebook_location on annotation(book_row_id, toc_ordinal, progress, id)
where deleted_at IS NULL AND is_bookmark=0;
create index if not exists idx_annotation_recurrence on annotation(id)
where library_recurrence=1 AND deleted_at IS NULL;

-- Sync apply: remote change projection.



-- name: activate_remote_directory!
-- param: dir_id: &str
UPDATE dir SET deleted_at=NULL WHERE id=:dir_id;

-- name: apply_remote_book_dir_added!
-- param: dir_id: &str
-- param: content_hash: &BookId
INSERT INTO book_dir (dir_id, book_row_id, file_name, local_hash, is_downloaded, deleted_at)
VALUES (
    :dir_id,
    (SELECT row_id FROM book WHERE content_hash=:content_hash),
    NULL,
    NULL,
    0,
    NULL
)
ON CONFLICT(dir_id, book_row_id) DO UPDATE SET
    file_name = CASE WHEN book_dir.deleted_at IS NOT NULL THEN NULL ELSE book_dir.file_name END,
    deleted_at = NULL,
    trash_origin_dir_id = NULL,
    is_downloaded = max(book_dir.is_downloaded, excluded.is_downloaded);

-- name: apply_remote_book_dir_removed!
-- param: dir_id: &str
-- param: content_hash: &BookId
-- param: origin_folder_id: Option<&str>
INSERT INTO book_dir (dir_id, book_row_id, file_name, local_hash, is_downloaded, deleted_at, trash_origin_dir_id)
VALUES (
    :dir_id,
    (SELECT row_id FROM book WHERE content_hash=:content_hash),
    NULL,
    NULL,
    0,
    1,
    :origin_folder_id
)
ON CONFLICT(dir_id, book_row_id) DO UPDATE SET
    deleted_at = 1,
    trash_origin_dir_id = excluded.trash_origin_dir_id;

-- name: author_identity_by_stable_id?
-- param: stable_id: &str
SELECT id, stable_id FROM author_identity WHERE stable_id=:stable_id;

-- name: ensure_remote_directory_placeholder!
-- param: dir_id: &str
INSERT OR IGNORE INTO dir(id,parent_id,name,deleted_at)
VALUES(:dir_id,'00000000-0000-0000-0000-000000000000','Pending',1);

-- name: pdf_reader_metadata_upsert!
-- param: content_hash: &BookId
-- param: metadata: &[u8]
INSERT INTO pdf_reader_metadata VALUES(:content_hash,:metadata) ON CONFLICT(content_hash) DO UPDATE SET metadata=excluded.metadata WHERE metadata IS NOT excluded.metadata;

-- name: project_remote_directory!
-- param: dir_id: &str
-- param: parent_id: &str
-- param: name: &str
UPDATE dir SET parent_id=:parent_id, name=:name WHERE id=:dir_id;

-- name: read_sync_state_version_select?
-- param: state_kind: &str
-- param: state_key: &StateKey
-- param: state_subkey: &str
SELECT changed_at,conflict_rank,replica_id,replica_seq FROM sync_state_version
        WHERE state_kind=:state_kind AND state_key=:state_key AND state_subkey=:state_subkey;

-- name: reserve_write_lock!
UPDATE main.book SET row_id=row_id WHERE 0;

-- name: outbox_delete_for_ids!
-- param: payload: &str
DELETE FROM sync_outbox WHERE replica_seq IN (SELECT value FROM json_each(:payload));


-- name: pull_acknowledged_addresses ?
-- param: publisher_sequences: &SqlParam<'_>
SELECT state_kind,state_key,state_subkey FROM sync_outbox WHERE replica_seq IN (SELECT value FROM json_each(:publisher_sequences));

-- name: pull_book_exists ->
-- param: content_hash: &SqlParam<'_>
SELECT EXISTS(SELECT 1 FROM book WHERE content_hash=:content_hash);

-- name: pull_ensure_book !
-- param: content_hash: &SqlParam<'_>
-- param: search_title: &SqlParam<'_>
INSERT OR IGNORE INTO book(content_hash,search_title) VALUES(:content_hash,:search_title);

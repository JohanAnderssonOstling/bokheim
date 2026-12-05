-- Directory traversal, canonical locations, placements and queued work.

-- name: directory_read_sync_state_version_body ?
-- param: state_key: &SqlParam<'_>
SELECT body FROM sync_state_version WHERE state_key=:state_key AND state_subkey='' AND state_kind IN ('directory_name','directory_parent','directory_lifecycle') AND body IS NOT NULL;

-- name: directory_selected_paths?
-- param: directories: &str
-- param: books: &str
-- param: root_id: &str
-- Read only selected folders and their ancestors. UNION visits each ancestor
-- once and terminates cycles; only chains connected to the live root get paths.
WITH RECURSIVE requested(id) AS (
    SELECT value FROM json_each(:directories)
    UNION ALL
    SELECT DISTINCT bd.dir_id FROM json_each(:books) requested
    JOIN book b ON b.content_hash=unhex(requested.value) AND b.deleted_at IS NULL
    JOIN book_dir bd ON bd.book_row_id=b.row_id AND bd.deleted_at IS NULL
    UNION SELECT :root_id
), ancestors(id,parent_id,name) AS (
    SELECT requested.id,d.parent_id,d.name FROM requested
    LEFT JOIN dir d ON d.id=requested.id AND d.deleted_at IS NULL
    UNION
    SELECT parent.id,parent.parent_id,parent.name
    FROM ancestors child JOIN dir parent ON parent.id=child.parent_id
    WHERE child.id!=:root_id AND parent.deleted_at IS NULL
), paths(id,relative_path,depth) AS (
    SELECT id,'',0 FROM ancestors WHERE id=:root_id AND parent_id IS NOT NULL
    UNION ALL
    SELECT child.id,CASE WHEN parent.id=:root_id THEN child.name ELSE parent.relative_path||'/'||child.name END,parent.depth+1
    FROM paths parent JOIN ancestors child ON child.parent_id=parent.id
    WHERE child.id!=:root_id
)
SELECT ancestors.id,ancestors.parent_id,ancestors.name,paths.relative_path,paths.depth
FROM ancestors LEFT JOIN paths ON paths.id=ancestors.id;

-- name: directory_all_live_paths?
-- param: root_id: &str
-- Every directory has one parent. A cycle cannot be reached from the root;
-- exclude the root's own parent edge so each reachable folder is visited once.
WITH RECURSIVE paths(id,relative_path) AS (
    SELECT id,'' FROM dir WHERE id=:root_id AND deleted_at IS NULL
    UNION ALL
    SELECT child.id,CASE WHEN parent.id=:root_id THEN child.name ELSE parent.relative_path||'/'||child.name END
    FROM paths parent JOIN dir child ON child.parent_id=parent.id
    WHERE child.deleted_at IS NULL AND child.id!=:root_id
)
SELECT id,relative_path FROM paths;

-- name: directory_folder_destinations?
-- param: root_id: &str
WITH RECURSIVE paths(id,display_path,parent_id,name) AS (
    SELECT id,'',parent_id,name FROM dir WHERE id=:root_id AND deleted_at IS NULL
    UNION ALL
    SELECT child.id,CASE WHEN parent.display_path='' THEN child.name ELSE parent.display_path||' / '||child.name END,
           child.parent_id,child.name
    FROM paths parent JOIN dir child ON child.parent_id=parent.id
    WHERE child.deleted_at IS NULL AND child.id!=:root_id
)
SELECT id,display_path,parent_id,name FROM paths;

-- name: directory_work_roots ?
WITH RECURSIVE paths(id,relative_path) AS (
    SELECT id,'' FROM dir WHERE id='00000000-0000-0000-0000-000000000000'
    UNION ALL
    SELECT d.id,CASE WHEN paths.relative_path='' THEN d.name ELSE paths.relative_path||'/'||d.name END
    FROM paths JOIN dir d ON d.parent_id=paths.id
    WHERE d.deleted_at IS NULL AND d.id!=d.parent_id
)
SELECT paths.id FROM paths LEFT JOIN local_directory_projection p ON p.dir_id=paths.id
WHERE paths.relative_path!='' AND (p.relative_path IS NULL OR ltrim(p.relative_path,'/')!=paths.relative_path)
UNION SELECT p.dir_id FROM local_directory_projection p LEFT JOIN dir d ON d.id=p.dir_id WHERE d.id IS NULL;

-- name: directory_trashed_roots ?
-- param: root_ids: &SqlParam<'_>
SELECT id FROM dir WHERE id IN (SELECT value FROM json_each(:root_ids)) AND deleted_at IS NOT NULL;

-- name: directory_any_parent ->
-- param: id: &SqlParam<'_>
SELECT parent_id FROM dir WHERE id=:id;

-- name: directory_projected_name ->
-- param: id: &SqlParam<'_>
SELECT name FROM dir WHERE id=:id;

-- name: directory_canonical_location ->
-- param: id: &SqlParam<'_>
SELECT COALESCE(canonical_parent_id,parent_id),COALESCE(canonical_name,name) FROM dir WHERE id=:id;

-- name: directory_live_book_exists ->
-- param: content_hash: &SqlParam<'_>
SELECT EXISTS(SELECT 1 FROM book WHERE content_hash=:content_hash AND deleted_at IS NULL);

-- name: directory_live_subtree_placements ?
-- param: directory_ids: &SqlParam<'_>
SELECT bd.dir_id,b.content_hash FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE bd.dir_id IN (SELECT value FROM json_each(:directory_ids)) AND bd.deleted_at IS NULL AND b.deleted_at IS NULL;

-- name: directory_placements_trashed_from ?
-- param: trash_origin_dir_id: &SqlParam<'_>
SELECT bd.dir_id,b.content_hash FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id WHERE bd.trash_origin_dir_id=:trash_origin_dir_id;

-- name: directory_books_trashed_from ?
-- param: trash_origin_dir_id: &SqlParam<'_>
SELECT content_hash FROM book WHERE trash_origin_dir_id=:trash_origin_dir_id;

-- name: directory_live_book_folders ?
-- param: book_row_id: &SqlParam<'_>
SELECT dir_id FROM book_dir WHERE book_row_id=:book_row_id AND deleted_at IS NULL;

-- name: directory_clear_placement_hash !
-- param: dir_id: &SqlParam<'_>
-- param: content_hash: &SqlParam<'_>
UPDATE book_dir SET local_hash=NULL WHERE dir_id=:dir_id AND book_row_id=(SELECT row_id FROM book WHERE content_hash=:content_hash);

-- name: directory_clear_placement_download !
-- param: dir_id: &SqlParam<'_>
-- param: content_hash: &SqlParam<'_>
UPDATE book_dir SET is_downloaded=0 WHERE dir_id=:dir_id AND book_row_id=(SELECT row_id FROM book WHERE content_hash=:content_hash);

-- name: directory_children?
-- param: parents: &str
SELECT id FROM dir WHERE parent_id IN (SELECT value FROM json_each(:parents)) AND id!=parent_id;

-- name: directory_trashed_children?
-- param: parents: &str
SELECT id FROM dir WHERE COALESCE(canonical_parent_id,parent_id) IN (SELECT value FROM json_each(:parents)) AND id!=COALESCE(canonical_parent_id,parent_id) AND deleted_at IS NOT NULL;

-- name: live_directory_location?
-- param: dir_id: &str
SELECT parent_id,name FROM dir WHERE id=:dir_id AND deleted_at IS NULL;

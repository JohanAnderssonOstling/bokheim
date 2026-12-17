-- Sync cursor and recovery primitives.
--
-- Each entry is one bounded read or one bounded write. Page- and
-- chunk-sized looping belongs to the orchestrator, never to storage.

-- name: sync_state_inventory_page?
-- param: kind: &str
-- param: key: &StateKey
-- param: subkey: &str
SELECT state_kind,state_key,state_subkey FROM sync_state_version WHERE (state_kind,state_key,state_subkey)>(:kind,:key,:subkey)
ORDER BY state_kind,state_key,state_subkey LIMIT 256;

-- name: sync_cursor_recovery_pending ->
SELECT cursor_recovery_pending FROM sync_metadata WHERE singleton = 1;

-- name: sync_begin_cursor_recovery!
UPDATE sync_metadata SET pull_generation = NULL, last_pull_lifecycle_seq = NULL, last_pull_field_seq = NULL, cursor_recovery_pending = 1 WHERE singleton = 1;

-- name: sync_clear_cursor_recovery!
UPDATE sync_metadata SET cursor_recovery_pending = NULL WHERE singleton = 1;

-- name: sync_pull_cursor?
SELECT pull_generation, last_pull_lifecycle_seq, last_pull_field_seq FROM sync_metadata WHERE singleton = 1;

-- name: sync_write_pull_cursor!
-- param: generation: Option<&str>
-- param: lifecycle_revision: Option<i64>
-- param: field_revision: Option<i64>
UPDATE sync_metadata SET pull_generation=:generation, last_pull_lifecycle_seq=:lifecycle_revision, last_pull_field_seq=:field_revision WHERE singleton=1;

-- name: sync_set_last_successful_sync_at!
-- param: value: i64
INSERT INTO sync_metadata(singleton, last_successful_sync_at) VALUES (1, :value)
ON CONFLICT(singleton) DO UPDATE SET last_successful_sync_at = excluded.last_successful_sync_at;

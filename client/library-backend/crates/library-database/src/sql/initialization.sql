-- Library initialization and database integrity checks.

-- name: initialization_replica_id ->
SELECT replica_id FROM sync_metadata WHERE singleton=1;

-- name: initialization_seed_library &
INSERT OR IGNORE INTO sync_clock VALUES(1,0);
            INSERT OR IGNORE INTO sync_metadata(singleton) VALUES(1);
            INSERT OR IGNORE INTO library_local_state(singleton) VALUES(1);
            INSERT INTO dir(id,parent_id,name,canonical_parent_id,canonical_name,lifecycle,deleted_at)
            VALUES('00000000-0000-0000-0000-000000000000','00000000-0000-0000-0000-000000000000','','00000000-0000-0000-0000-000000000000','',0,NULL)
            ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id,name=excluded.name,deleted_at=NULL;

-- name: initialization_quick_check ->
PRAGMA quick_check;

-- name: initialization_foreign_key_violations ->
SELECT count(*) FROM pragma_foreign_key_check;

-- name: initialization_checkpoint &
PRAGMA wal_checkpoint(TRUNCATE);

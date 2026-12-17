-- Sync outbox snapshots and acknowledgements.
--
-- The orchestrator reads a publishable snapshot, performs its network work
-- with no database reference held, then commits acknowledgements back. One
-- method call is one transaction; callers batch large id sets themselves.

-- name: sync_outbox_watermark ->
SELECT COALESCE(MAX(replica_seq), 0) FROM sync_outbox;

-- name: sync_acknowledge_mutations!
-- param: ids: &str
DELETE FROM sync_outbox WHERE replica_seq IN (SELECT value FROM json_each(:ids));

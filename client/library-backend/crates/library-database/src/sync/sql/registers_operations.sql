-- Merge mutable registers and schedule exact publications and recovery.

-- name: registers_store !
-- param: state_kind: &SqlParam<'_>
-- param: state_key: &SqlParam<'_>
-- param: state_subkey: &SqlParam<'_>
-- param: changed_at: &SqlParam<'_>
-- param: conflict_rank: &SqlParam<'_>
-- param: replica_id: &SqlParam<'_>
-- param: replica_seq: &SqlParam<'_>
-- param: body: &SqlParam<'_>
-- param: book_key: &SqlParam<'_>
INSERT INTO sync_state_version(state_kind,state_key,state_subkey,changed_at,conflict_rank,replica_id,replica_seq,body,book_key)
         VALUES(:state_kind,:state_key,:state_subkey,:changed_at,:conflict_rank,:replica_id,:replica_seq,:body,:book_key)
         ON CONFLICT(state_kind,state_key,state_subkey) DO UPDATE SET changed_at=excluded.changed_at,conflict_rank=excluded.conflict_rank,
         replica_id=excluded.replica_id,replica_seq=excluded.replica_seq,body=excluded.body,book_key=excluded.book_key;

-- name: registers_recovery_needed ->
-- param: state_kind: &SqlParam<'_>
-- param: state_key: &SqlParam<'_>
-- param: state_subkey: &SqlParam<'_>
SELECT EXISTS(SELECT 1 FROM sync_state_version v
WHERE v.state_kind=:state_kind AND v.state_key=:state_key AND v.state_subkey=:state_subkey AND v.body IS NOT NULL
AND NOT EXISTS(SELECT 1 FROM sync_outbox q WHERE q.state_kind=v.state_kind AND q.state_key=v.state_key AND q.state_subkey=v.state_subkey));

-- name: registers_allocate_sequence ->
UPDATE sync_metadata SET replica_seq=replica_seq+1 WHERE singleton=1 AND replica_seq<9223372036854775807 RETURNING replica_seq;

-- name: registers_replica_id ->
SELECT replica_id FROM sync_metadata WHERE singleton=1;

-- name: registers_schedule_publication !
-- param: replica_seq: &SqlParam<'_>
-- param: state_kind: &SqlParam<'_>
-- param: state_key: &SqlParam<'_>
-- param: state_subkey: &SqlParam<'_>
INSERT INTO sync_outbox(replica_seq,state_kind,state_key,state_subkey,body,changed_at,winning_conflict_rank,winning_replica_id,winning_replica_seq)
SELECT :replica_seq,state_kind,state_key,state_subkey,body,changed_at,conflict_rank,replica_id,replica_seq
FROM sync_state_version WHERE state_kind=:state_kind AND state_key=:state_key AND state_subkey=:state_subkey AND body IS NOT NULL
ON CONFLICT(state_kind,state_key,state_subkey) DO UPDATE SET replica_seq=excluded.replica_seq,
    body=excluded.body,changed_at=excluded.changed_at,winning_conflict_rank=excluded.winning_conflict_rank,
    winning_replica_id=excluded.winning_replica_id,winning_replica_seq=excluded.winning_replica_seq;

-- name: registers_book_fields ?
-- param: book_key: &SqlParam<'_>
SELECT state_kind,state_key,state_subkey FROM sync_state_version WHERE book_key=:book_key AND state_kind!='book_lifecycle' AND body IS NOT NULL;

-- name: registers_canonical_body ->
-- param: state_kind: &SqlParam<'_>
-- param: state_key: &SqlParam<'_>
-- param: state_subkey: &SqlParam<'_>
SELECT body FROM sync_state_version WHERE state_kind=:state_kind AND state_key=:state_key AND state_subkey=:state_subkey AND body IS NOT NULL;

-- name: registers_has_value ->
-- param: state_kind: &SqlParam<'_>
-- param: state_key: &SqlParam<'_>
-- param: state_subkey: &SqlParam<'_>
SELECT EXISTS(SELECT 1 FROM sync_state_version WHERE state_kind=:state_kind AND state_key=:state_key AND state_subkey=:state_subkey AND body IS NOT NULL);

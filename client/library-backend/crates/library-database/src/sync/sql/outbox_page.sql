-- A book and its fields wait while its file is queued for upload, so other
-- devices never see a book they cannot open. Upload confirmation publishes them.
SELECT state_kind, state_key, sync_outbox.body, sync_outbox.changed_at, sync_outbox.replica_seq,
       sync_outbox.state_subkey, winning_conflict_rank, winning_replica_id, winning_replica_seq
FROM sync_outbox
WHERE (state_kind = 'book_lifecycle') = :lifecycles
  AND sync_outbox.replica_seq > :after AND sync_outbox.replica_seq <= :through
  AND NOT EXISTS (
      SELECT 1 FROM sync_mutation_issue issue
      WHERE issue.publisher_seq = sync_outbox.replica_seq AND issue.issue_class = 2
  )
  AND NOT EXISTS (
      SELECT 1 FROM sync_state_version version
      JOIN book_transfer transfer ON transfer.content_hash = version.book_key
      WHERE version.state_kind = sync_outbox.state_kind AND version.state_key = sync_outbox.state_key AND version.state_subkey = sync_outbox.state_subkey
        AND transfer.upload_id IS NOT NULL AND transfer.server_has_book = 0
  )
ORDER BY sync_outbox.replica_seq ASC
LIMIT :limit;

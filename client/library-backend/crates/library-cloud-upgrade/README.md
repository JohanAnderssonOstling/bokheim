# Cloud storage 34 → 42

This offline maintenance tool converts the deployed typed storage-34 records
to the storage-42 format used by Bokheim 0.1.19. The frozen generated schema
`state-v34.proto` comes from source commit `32b97767`. Only 32-byte identities
and the old `03`-tagged initial-content identities are supported; older scoped
identities require a separate migration and are rejected.

The converter handles typed reading and navigation locations, annotation
provenance and recurrence, PDF metadata, and audiobook track ownership. The Rust
executable validates every converted record using the current client codec,
checks its projected address, book identity and conflict rank, and writes the
canonical current encoding only when every record succeeds.

1. Export every `sync_state` row as JSON lines with the fields `library_id`,
   `kind`, `entity_key`, `entity_subkey`, `content_hash`, `version_rank`,
   `changed_at`, `replica_id`, `replica_seq`, `server_seq`, and `value`. Encode
   byte columns as lowercase hexadecimal, retaining SQL nulls. Protect the file
   because it contains private library data.
2. Run `python3 convert-v34.py before.jsonl converted.jsonl`. This requires
   `protoc` and Python protobuf. Generated descriptors stay in the checkout's
   `target/cloud-state-upgrade/` directory.
3. Build `cargo build --release -p library-cloud-upgrade`, then run
   `target/release/library-cloud-upgrade converted.jsonl validated.jsonl`.
4. On the serving host, stop `bokheim-sync`, take a full PostgreSQL backup with
   `pg_dump --format=custom --dbname=bokheim`, and verify it with `pg_restore
   --list`. Run the following as root, with `apply.sql` beside `apply.py`:

   ```sh
   python3 apply.py /protected/before.jsonl /protected/validated.jsonl
   ```

5. Start `bokheim-sync`. Verify its public readiness and actual authenticated
   account refresh, synchronization and asset downloads.

`apply.py` retains hard links under the new private book and thumbnail names;
catalog books retain their existing verified checksum-addressed pins. Missing
files, conflicting destination files, unexpected IDs, or a database that has
changed since export abort the operation. In that case, restart the old service
and prepare a fresh snapshot if necessary. Additional file aliases are harmless
and may remain after an aborted attempt; original paths are never removed.

The database conversion locks the affected tables and runs in one transaction.
It archives original state, ownership, asset and accounting rows in
`bokheim_upgrade_archive.*_before_storage42`. Foreign-key constraints are
recreated and validated before commit; synchronization triggers are restored.
Authored versions, library IDs, record counts and storage charges stay unchanged.
The history generation changes so clients pull converted records again.

Original payloads retain retired PDF caches and page scroll offsets that the
current model does not expose; primary annotations, page locations, progress and
reading positions are converted. The migration is deliberately one-time and
refuses to overwrite its archive on another run. A rollback must restore the
verified full database backup and corresponding previous server together,
before allowing clients to reconnect.

\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout='15s';
SELECT pg_advisory_xact_lock(hashtext('bokheim-schema-upgrade'));
LOCK TABLE libraries,sync_state,blob_object,user_blob_charge,user_blob_reference,
 library_blob_claim,book_upload_reservation,user_thumbnail_charge,
 thumbnail_upload_reservation,asset_cleanup_queue IN ACCESS EXCLUSIVE MODE;
CREATE TEMP TABLE original_raw(data jsonb);
CREATE TEMP TABLE converted_raw(data jsonb);
COPY original_raw FROM :'before' WITH(FORMAT csv,DELIMITER E'\x02',QUOTE E'\x01');
COPY converted_raw FROM :'after' WITH(FORMAT csv,DELIMITER E'\x02',QUOTE E'\x01');
CREATE TEMP TABLE original AS SELECT (data->>'server_seq')::bigint seq,data FROM original_raw;
CREATE TEMP TABLE converted AS SELECT (data->>'server_seq')::bigint seq,data FROM converted_raw;
CREATE UNIQUE INDEX ON original(seq);
CREATE UNIQUE INDEX ON converted(seq);
DO $$ BEGIN
 IF (SELECT count(*) FROM original)<>(SELECT count(*) FROM sync_state)
 OR (SELECT count(*) FROM converted)<>(SELECT count(*) FROM original) THEN
  RAISE EXCEPTION 'Snapshot row counts changed; export and validate again';
 END IF;
 IF EXISTS(SELECT 1 FROM sync_state s FULL JOIN original o ON o.seq=s.server_seq
 WHERE o.data IS DISTINCT FROM jsonb_build_object(
 'library_id',s.library_id,'kind',s.kind,'entity_key',encode(s.entity_key,'hex'),
 'entity_subkey',s.entity_subkey,'content_hash',encode(s.content_hash,'hex'),
 'version_rank',s.version_rank,'changed_at',s.changed_at,'replica_id',s.replica_id,
 'replica_seq',s.replica_seq,'server_seq',s.server_seq,'value',encode(s.value,'hex'))) THEN
  RAISE EXCEPTION 'Database differs from reviewed source; no conversion applied';
 END IF;
 IF EXISTS(SELECT 1 FROM original o FULL JOIN converted c USING(seq)
 WHERE (o.data-ARRAY['entity_key','content_hash','value']) IS DISTINCT FROM
       (c.data-ARRAY['entity_key','content_hash','value'])) THEN
  RAISE EXCEPTION 'Authored versions or library identities changed';
 END IF;
END $$;
CREATE TEMP TABLE book_map AS SELECT DISTINCT decode(o.data->>'content_hash','hex') old_id,
 decode(c.data->>'content_hash','hex') new_id FROM original o JOIN converted c USING(seq)
 WHERE o.data->>'content_hash' IS NOT NULL;
CREATE UNIQUE INDEX ON book_map(old_id);
CREATE UNIQUE INDEX ON book_map(new_id);
DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM book_map WHERE octet_length(new_id)<>32 OR
  NOT(old_id=new_id OR (octet_length(old_id)=33 AND get_byte(old_id,0)=3 AND substring(old_id from 2)=new_id))) THEN
  RAISE EXCEPTION 'Unsupported identity conversion';
 END IF;
 IF EXISTS(SELECT 1 FROM blob_object b WHERE octet_length(b.content_hash)<>32
  AND NOT EXISTS(SELECT 1 FROM book_map m WHERE m.old_id=b.content_hash)) THEN
  RAISE EXCEPTION 'Unmapped blob identity';
 END IF;
END $$;
CREATE SCHEMA IF NOT EXISTS bokheim_upgrade_archive;
CREATE TABLE bokheim_upgrade_archive.sync_state_before_storage42 AS TABLE sync_state;
CREATE TABLE bokheim_upgrade_archive.blob_object_before_storage42 AS TABLE blob_object;
CREATE TABLE bokheim_upgrade_archive.user_blob_charge_before_storage42 AS TABLE user_blob_charge;
CREATE TABLE bokheim_upgrade_archive.user_blob_reference_before_storage42 AS TABLE user_blob_reference;
CREATE TABLE bokheim_upgrade_archive.library_blob_claim_before_storage42 AS TABLE library_blob_claim;
CREATE TABLE bokheim_upgrade_archive.book_upload_reservation_before_storage42 AS TABLE book_upload_reservation;
CREATE TABLE bokheim_upgrade_archive.user_thumbnail_charge_before_storage42 AS TABLE user_thumbnail_charge;
CREATE TABLE bokheim_upgrade_archive.thumbnail_upload_reservation_before_storage42 AS TABLE thumbnail_upload_reservation;
CREATE TABLE bokheim_upgrade_archive.asset_cleanup_queue_before_storage42 AS TABLE asset_cleanup_queue;
CREATE TABLE bokheim_upgrade_archive.sync_history_before_storage42 AS TABLE sync_history;
CREATE TABLE bokheim_upgrade_archive.storage_accounts_before_storage42 AS TABLE user_storage_account;
-- Recreate these exact constraints after both sides have moved; PostgreSQL
-- validates every reference before commit. No integrity checks stay disabled.
CREATE TEMP TABLE foreign_keys AS SELECT c.conrelid::regclass AS table_name,c.conname AS constraint_name,
 pg_get_constraintdef(c.oid) AS constraint_definition FROM pg_constraint c
 WHERE c.contype='f' AND c.confrelid='blob_object'::regclass;
DO $$ DECLARE item record; BEGIN
 FOR item IN SELECT * FROM foreign_keys LOOP
  EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I',item.table_name,item.constraint_name);
 END LOOP;
END $$;
ALTER TABLE sync_state DISABLE TRIGGER USER;
UPDATE sync_state s SET entity_key=decode(c.data->>'entity_key','hex'),
 content_hash=decode(c.data->>'content_hash','hex'),value=decode(c.data->>'value','hex')
 FROM converted c WHERE s.server_seq=c.seq;
ALTER TABLE sync_state ENABLE TRIGGER USER;
UPDATE user_blob_charge t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
UPDATE user_blob_reference t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
UPDATE library_blob_claim t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
UPDATE book_upload_reservation t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
UPDATE asset_cleanup_queue t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
UPDATE user_thumbnail_charge t SET content_hash=encode(m.new_id,'hex') FROM book_map m WHERE t.content_hash=encode(m.old_id,'hex') AND m.old_id<>m.new_id;
UPDATE thumbnail_upload_reservation t SET content_hash=encode(m.new_id,'hex') FROM book_map m WHERE t.content_hash=encode(m.old_id,'hex') AND m.old_id<>m.new_id;
UPDATE blob_object t SET content_hash=m.new_id FROM book_map m WHERE t.content_hash=m.old_id AND m.old_id<>m.new_id;
DO $$ DECLARE item record; BEGIN
 FOR item IN SELECT * FROM foreign_keys LOOP
  EXECUTE format('ALTER TABLE %s ADD CONSTRAINT %I %s',item.table_name,item.constraint_name,item.constraint_definition);
 END LOOP;
 IF EXISTS((SELECT * FROM user_storage_account EXCEPT SELECT * FROM bokheim_upgrade_archive.storage_accounts_before_storage42)
 UNION ALL (SELECT * FROM bokheim_upgrade_archive.storage_accounts_before_storage42 EXCEPT SELECT * FROM user_storage_account)) THEN
  RAISE EXCEPTION 'Storage accounting changed during conversion';
 END IF;
 IF (SELECT count(*) FROM sync_state)<>(SELECT count(*) FROM original)
 OR (SELECT count(*) FROM blob_object)<>(SELECT count(*) FROM bokheim_upgrade_archive.blob_object_before_storage42)
 OR EXISTS(SELECT 1 FROM sync_state WHERE content_hash IS NOT NULL AND octet_length(content_hash)<>32) THEN
  RAISE EXCEPTION 'Converted state failed final invariants';
 END IF;
END $$;
UPDATE sync_payload_migration SET version=42 WHERE singleton=true;
UPDATE sync_history SET generation=gen_random_uuid() WHERE singleton=true;
COMMIT;

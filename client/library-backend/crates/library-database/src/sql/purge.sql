-- Retire book state while retaining lifecycle intent and file cleanup.

-- name: purge_book_publications !
-- param: book_key: &SqlParam<'_>
DELETE FROM sync_outbox WHERE (state_kind,state_key,state_subkey) IN (SELECT state_kind,state_key,state_subkey FROM sync_state_version WHERE book_key=:book_key AND state_kind!='book_lifecycle');

-- name: purge_book_registers !
-- param: book_key: &SqlParam<'_>
DELETE FROM sync_state_version WHERE book_key=:book_key AND state_kind!='book_lifecycle';

-- name: purge_delete_book !
-- param: content_hash: &SqlParam<'_>
DELETE FROM book WHERE content_hash=:content_hash;

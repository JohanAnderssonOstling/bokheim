WITH ownership AS (
    INSERT INTO user_blob_charge(user_id,content_hash,byte_checksum) VALUES($1,$2,$3)
    ON CONFLICT(user_id,content_hash) DO NOTHING
)
INSERT INTO user_canonical_charge(user_id,byte_checksum) VALUES($1,$3)
ON CONFLICT(user_id,byte_checksum) DO NOTHING;

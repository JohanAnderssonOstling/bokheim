-- Upload identities are never reused, including after a completed upload.
CREATE TABLE IF NOT EXISTS upload_clock(singleton INTEGER PRIMARY KEY CHECK(singleton=1), sequence INTEGER NOT NULL CHECK(sequence>=0)) STRICT;
INSERT OR IGNORE INTO upload_clock SELECT 1,MAX(COALESCE(MAX(upload_id),0),0) FROM book_transfer;
CREATE TRIGGER upload_clock_insert AFTER INSERT ON book_transfer BEGIN
    UPDATE upload_clock SET sequence=NEW.upload_id WHERE singleton=1 AND sequence<NEW.upload_id;
END;
CREATE TRIGGER upload_clock_update AFTER UPDATE OF upload_id ON book_transfer BEGIN
    UPDATE upload_clock SET sequence=NEW.upload_id WHERE singleton=1 AND sequence<NEW.upload_id;
END;

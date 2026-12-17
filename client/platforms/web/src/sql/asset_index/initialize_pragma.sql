CREATE TABLE IF NOT EXISTS asset_file(name TEXT PRIMARY KEY, physical_name TEXT NOT NULL, byte_length INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS asset_file_physical ON asset_file(physical_name);
CREATE TABLE IF NOT EXISTS reference_selection(name TEXT PRIMARY KEY NOT NULL, filename TEXT NOT NULL);

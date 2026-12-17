-- Exact path names and subtree walks including deleted folders share this
-- parent index. Portable sibling identity remains enforced separately.
CREATE INDEX IF NOT EXISTS idx_dir_parent_name ON dir(parent_id,name);

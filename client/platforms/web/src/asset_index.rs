//! Indexed logical asset names.

pub(super) fn initialize(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "synchronous", "FULL")?;
    let transaction = conn.unchecked_transaction()?;
    transaction.execute_batch(include_str!("sql/asset_index/initialize_pragma.sql"))?;
    transaction.commit()
}

pub(super) fn publish(conn: &rusqlite::Connection, name: &str, physical: &str, length: u64) -> rusqlite::Result<()> {
    conn.execute(include_str!("sql/asset_index/publish_insert.sql"), rusqlite::params![name, physical, length as i64])?;
    Ok(())
}

/// The physical directory is removed first. Clear its logical names and
/// cache entries in one transaction so a retry after interruption is safe.
pub(super) fn purge_library(conn: &rusqlite::Connection, library: &str) -> rusqlite::Result<()> {
    let logical = format!("assets/{library}/");
    let logical_upper = format!("assets/{library}0");
    conn.execute("DELETE FROM asset_file WHERE name>=?1 AND name<?2", rusqlite::params![logical, logical_upper])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_records_replacement_and_preserves_existing_files() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        publish(&conn, "assets/a/book/existing", "keep", 2).unwrap();
        publish(&conn, "assets/a/book/new", "first", 3).unwrap();
        publish(&conn, "assets/a/book/new", "replacement", 5).unwrap();
        initialize(&conn).unwrap();
        assert_eq!(conn.query_row(include_str!("sql/asset_index/publishing_records_replacement_and_preserves_existing_files_select.sql"), [], |r| r.get::<_, String>(0)).unwrap(), "replacement");
        assert_eq!(conn.query_row(include_str!("sql/asset_index/publishing_records_replacement_and_preserves_existing_files_select_2.sql"), [], |r| r.get::<_, String>(0)).unwrap(), "keep");
    }

    #[test]
    fn purging_one_library_preserves_other_library_assets() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        for (name, physical) in [("assets/a/book/first", "__libraries/a/book/one"), ("assets/a/thumbnail/first", "__libraries/a/thumbnail/two"), ("assets/ab/book/second", "__libraries/ab/book/three")] {
            publish(&conn, name, physical, 10).unwrap();
        }

        purge_library(&conn, "a").unwrap();
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM asset_file", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(conn.query_row("SELECT name FROM asset_file", [], |row| row.get::<_, String>(0)).unwrap(), "assets/ab/book/second");
    }
}

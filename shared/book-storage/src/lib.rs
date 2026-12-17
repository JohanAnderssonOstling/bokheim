//! Metadata reads shared by library and catalog databases.
use book_model::{AuthorId, BookDetails, Contributor, MarcRelatorCode};
use metadata_contract::record_transport;
use rusqlite::types::{Type, ValueRef};
use rusqlite::{Connection, Error, OptionalExtension, Result, Row};

pub fn metadata_from_row(row: &Row<'_>, column: usize) -> Result<Option<BookDetails>> {
    match row.get_ref(column)? {
        ValueRef::Null => Ok(None),
        ValueRef::Blob(bytes) => record_transport::decode_details(bytes).map(Some).map_err(|error| Error::FromSqlConversionFailure(column, Type::Blob, Box::new(error))),
        value => Err(Error::InvalidColumnType(column, row.as_ref().column_name(column)?.to_owned(), value.data_type())),
    }
}

pub fn metadata(db: &Connection, book: i64) -> Result<Option<BookDetails>> {
    Ok(db.prepare_cached("SELECT metadata FROM book_metadata WHERE book_row_id=?1")?.query_row([book], |row| metadata_from_row(row, 0)).optional()?.flatten())
}

pub fn contributor_from_row(row: &Row<'_>, role: MarcRelatorCode) -> Result<Contributor> {
    let identity: String = row.get(0)?;
    let identity = AuthorId::parse_str(&identity).map_err(|error| Error::FromSqlConversionFailure(0, Type::Text, Box::new(error)))?;
    Contributor::with_id(identity, row.get::<_, String>(1)?, role).map_err(|error| Error::FromSqlConversionFailure(1, Type::Text, Box::new(error)))
}

/// Libraries retain credit order; catalog author lists use alphabetical order.
pub fn contributors(db: &Connection, book: i64, role: MarcRelatorCode, alphabetical: bool) -> Result<Vec<Contributor>> {
    let order = if alphabetical { "credit.name,identity.stable_id" } else { "credit.position" };
    let sql = format!("SELECT identity.stable_id,credit.name FROM book_contributor credit JOIN author_identity identity ON identity.id=credit.author_identity_id WHERE credit.book_row_id=?1 AND credit.role=?2 ORDER BY {order}");
    db.prepare_cached(&sql)?.query_map(rusqlite::params![book, &role.0[..]], |row| contributor_from_row(row, role))?.collect()
}

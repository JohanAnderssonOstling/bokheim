//! SQLite ownership and the persisted browse projection of a catalog snapshot.
use super::{CatalogBook, FORMAT_VERSION, read_sources_for, release};
use crate::{DatabaseError, attach_taxonomy, taxonomy_update};
use book_model::{AUTHOR_MARC_RELATOR_CODE, BookFormat, BookRecord, BookSubject, normalize_search_text};
use content_address::ContentHash;
use description_storage::{Source as DescriptionSource, read as read_description};
use library_model::CardKey;
use rusqlite::{
    Connection, Error as SqlError, OptionalExtension, Row,
    backup::{Backup, StepResult},
    functions::FunctionFlags,
    params,
    types::Type,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use subject_projection::{CATALOG_CONCEPT_SOURCE, UNIFIED_SYSTEM_ID};
use url::Url;

struct ActiveCatalog {
    connection: Connection,
    path: Option<PathBuf>,
}
static ACTIVE: OnceLock<Mutex<ActiveCatalog>> = OnceLock::new();
// One update owns staging through publication. Catalog reads use only ACTIVE.
pub(super) static UPDATES: Mutex<()> = Mutex::new(());
static EMPTY: Mutex<Option<Connection>> = Mutex::new(None);
const PROJECTION_VERSION: i64 = 24;
const SCHEMA: &str = metadata_contract::catalog::SCHEMA;

fn subject_from_row(row: &Row<'_>) -> rusqlite::Result<BookSubject> {
    let concept = row.get::<_, i64>(0)?;
    let code = format!("concept:{concept}");
    let label = row.get::<_, Option<String>>(1)?.unwrap_or_else(|| code.clone());
    BookSubject::new(None, label, CATALOG_CONCEPT_SOURCE, Some(UNIFIED_SYSTEM_ID.into()), Some(code)).map_err(|error| SqlError::FromSqlConversionFailure(0, Type::Integer, Box::new(error)))
}

/// Validate immutable metadata once when a snapshot is admitted.
fn validate_snapshot(db: &Connection) -> Result<(), DatabaseError> {
    super::visit_sources(db, None, |_, _| {})?;
    let mut books =
        db.prepare("SELECT book.content_hash,book.title,book.subtitle,book.external,book.entry_url,book.download_url,book.format,book.year,stored.metadata FROM book LEFT JOIN book_metadata stored ON stored.book_row_id=book.row_id")?;
    let mut rows = books.query([])?;
    while let Some(book) = rows.next()? {
        book.get::<_, [u8; 32]>(0)?;
        book.get::<_, String>(1)?;
        book.get::<_, Option<String>>(2)?;
        book.get::<_, Option<i32>>(7)?;
        book_storage::metadata_from_row(book, 8)?.ok_or(SqlError::QueryReturnedNoRows)?;
        let external_url = book.get::<_, Option<String>>(4)?;
        let download_url = book.get::<_, Option<String>>(5)?;
        BookFormat::from_code(book.get(6)?).ok_or_else(|| DatabaseError::from("catalog entry has an unsupported file format"))?;
        if book.get::<_, bool>(3)? {
            let url = external_url.as_deref().ok_or_else(|| DatabaseError::from("external catalog entry has no URL"))?;
            for url in std::iter::once(url).chain(download_url.as_deref()) {
                let url = Url::parse(url)?;
                if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
                    return Err(DatabaseError::from("external catalog URL must use HTTP or HTTPS without credentials"));
                }
            }
        }
    }
    let mut authors =
        db.prepare("SELECT identity.stable_id,credit.name FROM book_contributor credit JOIN author_identity identity ON identity.id=credit.author_identity_id JOIN book ON book.row_id=credit.book_row_id WHERE credit.role=?1")?;
    for author in authors.query_map([&AUTHOR_MARC_RELATOR_CODE.0[..]], |row| book_storage::contributor_from_row(row, AUTHOR_MARC_RELATOR_CODE))? {
        author?;
    }
    Ok(())
}

/// Hold the catalog lock for selection, metadata and card loading together.
pub(crate) fn read<T>(query: impl FnOnce(&Connection) -> Result<T, DatabaseError>) -> Result<T, DatabaseError> {
    match ACTIVE.get() {
        Some(active) => {
            let database = active.lock().map_err(|_| DatabaseError::from("catalog database lock is poisoned"))?;
            let snapshot = database.connection.unchecked_transaction()?;
            let result = query(&snapshot)?;
            snapshot.commit()?;
            Ok(result)
        }
        None => {
            let mut empty = EMPTY.lock().map_err(|_| DatabaseError::from("catalog database lock is poisoned"))?;
            if empty.is_none() {
                let connection = Connection::open_in_memory()?;
                connection.execute_batch(SCHEMA)?;
                attach_taxonomy(&connection)?;
                configure_title_matching(&connection)?;
                *empty = Some(connection);
            }
            query(empty.as_ref().expect("empty catalog is initialized"))
        }
    }
}

fn configure_title_matching(connection: &Connection) -> Result<(), DatabaseError> {
    connection.create_scalar_function("catalog_title_key", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |context| Ok(context.get::<String>(0)?.trim().to_ascii_lowercase()))?;
    connection.create_scalar_function("normalize_search_text", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |context| Ok(normalize_search_text(&context.get::<String>(0)?)))?;
    Ok(())
}

fn activate_connection(connection: Connection, path: Option<PathBuf>) -> Result<(), DatabaseError> {
    configure_title_matching(&connection)?;
    connection.set_prepared_statement_cache_capacity(128);
    connection.pragma_update(None, "query_only", true)?;
    connection.pragma_update(None, "cache_size", -2048)?;
    ACTIVE.set(Mutex::new(ActiveCatalog { connection, path })).map_err(|_| DatabaseError::from("the catalog can only be activated once per process"))
}

/// Reads and indexes one catalog database; records and navigation have one
/// on-disk copy. Browse tables are rebuilt only for a changed schema or taxonomy.
pub fn activate_path(path: &Path) -> Result<Option<u64>, DatabaseError> {
    let _update = UPDATES.lock().map_err(|_| DatabaseError::from("catalog update lock is poisoned"))?;
    if ACTIVE.get().is_some() {
        return Err(DatabaseError::from("the catalog can only be activated once per process"));
    }
    let prepared = prepare_path(path).unwrap_or_else(|error| {
        log::warn!("catalog selection requires recovery: {error}");
        None
    });
    let prepared = if prepared.is_none() {
        if let Some(previous) = open_existing_catalog(&path.with_extension("previous.sqlite3"))?
            && matches!(release(&previous), Ok((_, FORMAT_VERSION)))
            && compatible(&previous)?
        {
            let mut destination = Connection::open(path)?;
            publish_snapshot(&previous, &mut destination)?;
        }
        prepare_path(path)?
    } else {
        prepared
    };
    let Some((release, connection)) = prepared else { return Ok(None) };
    activate_connection(connection, Some(path.to_owned()))?;
    Ok(Some(release))
}

fn prepare_path(path: &Path) -> Result<Option<(u64, Connection)>, DatabaseError> {
    let Some(mut connection) = open_existing_catalog(path)? else { return Ok(None) };
    let Ok((release_id, format)) = release(&connection) else { return Ok(None) };
    if format != FORMAT_VERSION {
        return Ok(None);
    }
    if !compatible(&connection)? {
        return Ok(None);
    }
    connection.pragma_update(None, "cache_size", -2048)?;
    attach_taxonomy(&connection)?;
    let revision = taxonomy_update::revision(&connection)?;
    let cached = connection
        .query_row("SELECT version,release_id,format_version,taxonomy_revision FROM catalog_browse_revision WHERE singleton=1", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? as u64, row.get::<_, u32>(2)?, row.get::<_, String>(3)?))
        })
        .optional();
    let overridden = std::env::var_os("BOKHEIM_CATALOG_FILE").is_some_and(|local| Path::new(&local) == path);
    let validated = matches!(&cached, Ok(Some((version, source_release, source_format, _))) if *version == PROJECTION_VERSION && *source_release == release_id && *source_format == format);
    let projected = matches!(cached, Ok(Some((_, _, _, ref taxonomy))) if taxonomy == &revision);
    if overridden || !validated || !projected {
        let tx = connection.transaction()?;
        if overridden || !validated {
            validate_snapshot(&tx)?;
        }
        build_projection_in(&tx, &revision)?;
        tx.commit()?;
    }
    Ok(Some((release_id, connection)))
}

/// Catalog reads may first need rollback recovery. Detach a published hard link
/// before opening it writable, then let SQLite recover before probing its schema.
fn open_existing_catalog(path: &Path) -> Result<Option<Connection>, DatabaseError> {
    #[cfg(unix)]
    {
        if !path.try_exists()? {
            return Ok(None);
        }
        make_private(path)?;
    }
    crate::sqlite::open_existing_writable(path)
}

/// Published snapshots can be hard-linked into the app-data directory. Detach
/// that link before adding local tables so published release bytes stay intact.
#[cfg(unix)]
fn make_private(path: &Path) -> Result<(), DatabaseError> {
    use std::os::unix::fs::MetadataExt;
    if std::fs::metadata(path)?.nlink() > 1 {
        let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::copy(path, &temporary)?;
        std::fs::rename(&temporary, path)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_private(_path: &Path) -> Result<(), DatabaseError> {
    Ok(())
}

pub(super) fn store_snapshot(source: &mut Connection, path: &Path) -> Result<(), DatabaseError> {
    let started = web_time::Instant::now();
    prepare_snapshot(source)?;
    log::debug!(target: "book_startup", "catalog_update phase=prepare_complete elapsed_ms={}", started.elapsed().as_millis());

    if let Some(active) = ACTIVE.get() {
        let mut active = active.lock().map_err(|_| DatabaseError::from("catalog database lock is poisoned"))?;
        if active.path.as_deref() == Some(path) {
            let connection = &mut active.connection;
            connection.pragma_update(None, "query_only", false)?;
            let result = publish_snapshot(source, connection);
            let restore = connection.pragma_update(None, "query_only", true);
            restore?;
            return result;
        }
    }
    let mut destination = match open_existing_catalog(path)? {
        Some(connection) => connection,
        None => Connection::open(path)?,
    };
    destination.pragma_update(None, "cache_size", -2048)?;
    publish_snapshot(source, &mut destination)
}

/// SQLite publishes the prepared pages as one transaction into the existing
/// file, so library connections that attached it also see the new snapshot.
/// Replacing pages avoids dropping old parent tables with live foreign-key
/// relationships, which can otherwise perform quadratic constraint work.
fn publish_snapshot(source: &Connection, destination: &mut Connection) -> Result<(), DatabaseError> {
    let started = web_time::Instant::now();
    destination.flush_prepared_statement_cache();
    let backup = Backup::new(source, destination)?;
    match backup.step(-1)? {
        StepResult::Done => {
            log::debug!(target: "book_startup", "catalog_update phase=publish_complete elapsed_ms={}", started.elapsed().as_millis());
            Ok(())
        }
        _ => Err(DatabaseError::from("catalog is busy; its update was not published")),
    }
}

/// Add browse tables to the staged database before publishing it to readers.
fn prepare_snapshot(source: &mut Connection) -> Result<(), DatabaseError> {
    if !compatible(source)? {
        return Err(DatabaseError::from("catalog requires a newer selected taxonomy"));
    }
    source.pragma_update(None, "foreign_keys", true)?;
    attach_taxonomy(source)?;
    let revision = taxonomy_update::revision(source)?;
    let tx = source.transaction()?;
    validate_snapshot(&tx)?;
    build_projection_in(&tx, &revision)?;
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(DatabaseError::from("catalog contains invalid foreign keys"));
    }
    tx.commit()?;
    source.execute_batch("VACUUM")?;
    Ok(())
}

/// Activation entry point for callers supplying a small SQLite image.
/// Application startup uses activate_path, including in the browser's OPFS VFS.
pub fn activate(image: Vec<u8>) -> Result<(), DatabaseError> {
    let _update = UPDATES.lock().map_err(|_| DatabaseError::from("catalog update lock is poisoned"))?;
    let mut source = Connection::open_in_memory()?;
    source.deserialize_read_exact("main", image.as_slice(), image.len(), false)?;
    drop(image);
    if release(&source)?.1 != FORMAT_VERSION {
        return Err(DatabaseError::from("unsupported catalog snapshot format"));
    }
    prepare_snapshot(&mut source)?;
    activate_connection(source, None)
}

/// Catalog requirements refer to the runtime release selected for this process.
fn compatible(source: &Connection) -> Result<bool, DatabaseError> {
    let format = release(source)?.1;
    if format != FORMAT_VERSION {
        return Err(DatabaseError::from("unsupported catalog snapshot format"));
    }
    let required: i64 = source.query_row("SELECT minimum_release FROM taxonomy_requirement WHERE singleton=1", [], |r| r.get(0))?;
    if required <= 0 {
        return Err(DatabaseError::from("invalid catalog taxonomy requirement"));
    }
    let selected = subject_projection::installed::selected_release()?;
    if required as u64 > selected {
        return Ok(false);
    }
    let mut ids = source.prepare("SELECT DISTINCT concept_id FROM book_concept")?;
    for id in ids.query_map([], |r| r.get::<_, i64>(0))? {
        let id = id?;
        if subject_projection::resolve_concept_identity(id).is_none() {
            return Err(DatabaseError::from(format!("catalog concept {id} is absent from the selected taxonomy")));
        }
    }
    Ok(true)
}

fn copy_snapshot(source: &Connection, path: &Path) -> Result<(), DatabaseError> {
    let mut destination = Connection::open(path)?;
    publish_snapshot(source, &mut destination)
}

pub(super) fn stage_snapshot(source: &Connection, path: &Path) -> Result<(), DatabaseError> {
    let integrity: String = source.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(DatabaseError::from("catalog integrity check failed"));
    }
    // Probe the dependency even if it cannot activate yet; malformed requirements never replace a pending image.
    let _ = compatible(source)?;
    let incoming_release = release(source)?.0;
    let pending = path.with_extension("pending.sqlite3");
    if let Some(existing) = open_existing_catalog(&pending)?
        && release(&existing).ok().is_some_and(|(release_id, _)| release_id > incoming_release)
    {
        return Ok(());
    }
    copy_snapshot(source, &pending)
}

fn remove_pending(path: &Path) -> Result<(), DatabaseError> {
    let pending = path.with_extension("pending.sqlite3");
    #[cfg(not(target_arch = "wasm32"))]
    if pending.exists() {
        std::fs::remove_file(&pending)?;
    }
    #[cfg(target_arch = "wasm32")]
    client_platform_web::web_storage::remove_reference_database(pending.to_str().ok_or_else(|| DatabaseError::from("catalog locator is not UTF-8"))?)?;
    Ok(())
}

pub(super) fn apply_pending(path: &Path) -> Result<bool, DatabaseError> {
    let Some(mut source) = open_existing_catalog(&path.with_extension("pending.sqlite3"))? else {
        return Ok(false);
    };
    if !compatible(&source)? {
        return Ok(false);
    }
    if let Some(current) = open_existing_catalog(path)? {
        if release(&current)?.0 >= release(&source)?.0 {
            drop(source);
            if let Err(error) = remove_pending(path) {
                log::warn!("completed catalog cache cleanup will retry: {error}");
            }
            return Ok(false);
        }
        copy_snapshot(&current, &path.with_extension("previous.sqlite3"))?;
    }
    store_snapshot(&mut source, path)?;
    drop(source);
    if let Err(error) = remove_pending(path) {
        log::warn!("completed catalog cache cleanup will retry: {error}");
    }
    Ok(true)
}

#[cfg(test)]
mod published_concept_tests {
    use super::*;

    #[test]
    fn compact_assignments_retain_identities_across_taxonomy_revisions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE snapshot(singleton INTEGER PRIMARY KEY,format_version INTEGER,release_id INTEGER); INSERT INTO snapshot VALUES(1,16,1);
             CREATE TABLE book(row_id INTEGER PRIMARY KEY,content_hash BLOB); CREATE TABLE book_concept(book_row_id INTEGER,concept_id INTEGER); CREATE TABLE book_unified_concept(book_row_id INTEGER,concept_id INTEGER,mapper_version INTEGER,PRIMARY KEY(book_row_id,concept_id));
             INSERT INTO book VALUES(1,zeroblob(32)),(2,randomblob(32)); INSERT INTO book_concept VALUES(1,3915);",
        )
        .unwrap();
        attach_taxonomy(&db).unwrap();
        build_projection_in(&db, "selected").unwrap();
        assert_eq!(db.query_row("SELECT book_row_id,concept_id FROM book_unified_concept", [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))).unwrap(), (1, 3915));
    }
}

fn build_projection_in(db: &Connection, taxonomy_revision: &str) -> Result<(), DatabaseError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS catalog_browse_revision(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL,release_id INTEGER NOT NULL,format_version INTEGER NOT NULL,taxonomy_revision TEXT NOT NULL) STRICT;
        DELETE FROM catalog_browse_revision; DELETE FROM book_unified_concept;",
    )?;
    let mut subjects = db.prepare(
        "SELECT assignment.concept_id,concept.preferred_label,assignment.book_row_id FROM book_concept assignment JOIN book ON book.row_id=assignment.book_row_id LEFT JOIN curated.concept ON concept.concept_id=assignment.concept_id",
    )?;
    let mut insert = db.prepare("INSERT OR IGNORE INTO book_unified_concept(book_row_id,concept_id,mapper_version) VALUES(?1,?2,0)")?;
    let mut resolved = HashMap::new();
    let mut rows = subjects.query([])?;
    while let Some(row) = rows.next()? {
        subject_from_row(row)?;
        let book = row.get::<_, i64>(2)?;
        let concept = row.get::<_, i64>(0)?;
        if let Some(concept) = *resolved.entry(concept).or_insert_with(|| subject_projection::resolve_concept_identity(concept)) {
            insert.execute(params![book, concept])?;
        }
    }
    let (release, format) = release(db)?;
    db.execute("INSERT INTO catalog_browse_revision VALUES(1,?1,?2,?3,?4)", params![PROJECTION_VERSION, i64::try_from(release)?, format, taxonomy_revision])?;
    Ok(())
}

pub fn contains(key: CardKey, external: Option<bool>) -> Result<bool, DatabaseError> {
    read(|db| Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM book WHERE content_hash=?1 AND (?2 IS NULL OR external=?2))", params![&key.0[..], external], |row| row.get(0))?))
}

pub fn audiobook_url(key: CardKey) -> Result<Option<String>, DatabaseError> {
    read(|db| Ok(db.query_row("SELECT book.download_url FROM book WHERE book.content_hash=?1 AND book.external=1 AND book.format=?2", params![&key.0[..], BookFormat::Mp3Folder as i64], |row| row.get(0)).optional()?.flatten()))
}

/// Loads one catalog record. Chapters come from the added book's own files.
pub fn entry(key: CardKey) -> Result<Option<CatalogBook>, DatabaseError> {
    read(|db| load_entry(db, key))
}

pub(crate) fn load_entry(db: &Connection, key: CardKey) -> Result<Option<CatalogBook>, DatabaseError> {
    let found = db
        .query_row(
            "SELECT row_id,external,format,search_title,search_author,duration_ms,description_id,CASE WHEN external=1 THEN entry_url END,CASE WHEN external=1 THEN download_url END,author FROM book WHERE content_hash=?1",
            [&key.0[..]],
            |row| {
                let duration = row.get::<_, Option<i64>>(5)?.map(u64::try_from).transpose().map_err(|error| SqlError::FromSqlConversionFailure(5, Type::Integer, Box::new(error)))?;
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    duration,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, String>(9)?,
                ))
            },
        )
        .optional()?;
    let Some((id, external, format, search_title, search_author, audiobook_duration_ms, description_id, external_url, download_url, author)) = found else { return Ok(None) };
    let metadata = book_storage::metadata(db, id)?.ok_or(SqlError::QueryReturnedNoRows)?;
    let title = metadata.title.clone();
    let subtitle = metadata.subtitle.clone();
    let description = read_description(db, DescriptionSource::Catalog, description_id)?.ok_or(SqlError::QueryReturnedNoRows)?;
    let record = BookRecord { metadata, description };
    let concepts = db
        .prepare_cached("SELECT concept_id FROM book_unified_concept WHERE book_row_id=(SELECT row_id FROM book WHERE content_hash=?1) ORDER BY concept_id")?
        .query_map([&key.0[..]], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let sources = read_sources_for(db, &key.0)?;
    let languages = record.book.languages.iter().map(|language| crate::browse::options::base_language(language.as_str())).filter(|language| !language.is_empty()).collect();
    Ok(Some(CatalogBook {
        hash: (!external).then(|| ContentHash::from_bytes(key.0)),
        key,
        external_url,
        download_url,
        file_format: BookFormat::from_code(format).ok_or_else(|| DatabaseError::from("catalog entry has an unsupported file format"))?,
        audiobook_duration_ms,
        sources,
        title,
        subtitle,
        author,
        search_title,
        search_author,
        languages,
        concepts,
        record,
        toc: Vec::new(),
    }))
}

/// Only candidate recordings of this title need full author/language records.
pub fn audiobook_candidates(title: &str) -> Result<Vec<CatalogBook>, DatabaseError> {
    read(|db| audiobook_candidates_in(db, title))
}

fn audiobook_candidates_in(db: &Connection, title: &str) -> Result<Vec<CatalogBook>, DatabaseError> {
    let keys = db
        .prepare("SELECT book.content_hash FROM book WHERE book.external=1 AND book.format=?1 AND catalog_title_key(book.title)=catalog_title_key(?2) ORDER BY book.row_id")?
        .query_map(params![BookFormat::Mp3Folder as i64, title], |row| Ok(CardKey(row.get(0)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    keys.into_iter().map(|key| load_entry(db, key)?.ok_or_else(|| DatabaseError::from("catalog entry is missing"))).collect()
}

#[cfg(test)]
mod record_tests {
    use super::*;
    use book_model::{BookDetails, BookMetadata, Contributor, Identifier, LanguageTag, Scheme, Scope};
    use uuid::Uuid;

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        attach_taxonomy(&db).unwrap();
        db.execute_batch("INSERT INTO snapshot VALUES(1,16,1); INSERT INTO source VALUES(1,'example.org'); INSERT INTO description VALUES(1,'Shared description');").unwrap();
        for index in 1..=2 {
            let key = CardKey([index as u8; 32]);
            let external = index == 2;
            let format = if external { BookFormat::Mp3Folder } else { BookFormat::Epub };
            db.execute(
                "INSERT INTO book(row_id,content_hash,external,title,subtitle,description_id,year,format,entry_url,download_url) VALUES(?1,?2,?3,?4,'Subtitle',1,1984,?5,'https://example.org/book','https://example.org/audio.zip')",
                params![index, &key.0[..], external, format!("Book {index}"), format as i64],
            )
            .unwrap();
            db.execute("UPDATE book SET search_title=?2,source_priority=0 WHERE row_id=?1", params![index, format!("book {index}")]).unwrap();
            for author in [2, 1] {
                let author_id = index * 10 + author;
                db.execute("INSERT INTO author_identity(id,stable_id,name) VALUES(?1,?2,?3)", params![author_id, Uuid::from_u128(author_id as u128).to_string(), format!("Writer {index}-{author}")]).unwrap();
                db.execute("INSERT INTO book_contributor(book_row_id,position,author_identity_id,name,role) VALUES(?1,?2,?3,?4,?5)", params![index, author, author_id, format!("Writer {index}-{author}"), &AUTHOR_MARC_RELATOR_CODE.0[..]])
                    .unwrap();
            }
            let metadata = BookDetails {
                title: format!("Book {index}"),
                subtitle: Some("Subtitle".into()),
                contributors: book_storage::contributors(&db, index, AUTHOR_MARC_RELATOR_CODE, true).unwrap(),
                book: BookMetadata {
                    year: Some(1984),
                    languages: ["en-US", "sv-SE"].map(|tag| LanguageTag::parse(tag).unwrap()).into(),
                    identifiers: vec![
                        Identifier::new("9780306406157", Scheme::Isbn, Scope::Book).unwrap(),
                        Identifier::new("42", Scheme::Other("local".into()), Scope::Edition).unwrap(),
                        Identifier::new("value", Scheme::Other("serial".into()), Scope::Work).unwrap(),
                    ],
                    subjects: vec![BookSubject::new(None, "Subject", CATALOG_CONCEPT_SOURCE, Some(UNIFIED_SYSTEM_ID.into()), Some("concept:3915".into())).unwrap()],
                    ..Default::default()
                },
            };
            db.execute("UPDATE book SET author=?2 WHERE row_id=?1", params![index, format!("Writer {index}-1, Writer {index}-2")]).unwrap();
            db.execute("INSERT INTO book_metadata VALUES(?1,?2)", params![index, metadata_contract::record_transport::encode_details_bytes(&metadata).unwrap()]).unwrap();
            db.execute("INSERT INTO book_concept VALUES(?1,3915)", [index]).unwrap();
        }
        db
    }

    #[test]
    fn catalog_records_preserve_metadata_order_and_nullable_source_urls() {
        let db = fixture();
        for index in 1..=2 {
            let key = CardKey([index; 32]);
            let book = load_entry(&db, key).unwrap().unwrap();
            let external = index == 2;
            assert_eq!(book.hash, (!external).then(|| ContentHash::from_bytes(key.0)));
            assert_eq!(book.title, format!("Book {index}"));
            assert_eq!(book.subtitle.as_deref(), Some("Subtitle"));
            assert_eq!(book.record.description, "Shared description");
            assert_eq!(book.author, format!("Writer {index}-1, Writer {index}-2"));
            assert_eq!(book.record.contributors, [1, 2].map(|author| Contributor::with_id(Uuid::from_u128(u128::from(index) * 10 + author), format!("Writer {index}-{author}"), AUTHOR_MARC_RELATOR_CODE).unwrap()));
            assert_eq!(book.record.book.year, Some(1984));
            assert_eq!(
                book.record.book.identifiers,
                [
                    Identifier::new("9780306406157", Scheme::Isbn, Scope::Book).unwrap(),
                    Identifier::new("42", Scheme::Other("local".into()), Scope::Edition).unwrap(),
                    Identifier::new("value", Scheme::Other("serial".into()), Scope::Work).unwrap(),
                ]
            );
            assert_eq!(book.record.book.languages.iter().map(|language| language.as_str()).collect::<Vec<_>>(), ["en-US", "sv-SE"]);
            assert_eq!(book.languages, ["en", "sv"]);
            assert_eq!(book.record.book.subjects.len(), 1);
            assert_eq!(book.record.book.subjects[0].source(), CATALOG_CONCEPT_SOURCE);
            assert_eq!(book.record.book.subjects[0].code(), Some("concept:3915"));
            assert_eq!(book.external_url.as_deref(), external.then_some("https://example.org/book"));
            assert_eq!(book.download_url.as_deref(), external.then_some("https://example.org/audio.zip"));
            assert_eq!(book.format(), if external { BookFormat::Mp3Folder } else { BookFormat::Epub });
        }
        db.execute("UPDATE book SET entry_url=NULL,download_url=NULL WHERE external=1", []).unwrap();
        let book = load_entry(&db, CardKey([2; 32])).unwrap().unwrap();
        assert!(book.external_url.is_none());
        assert!(book.download_url.is_none());
        assert!(load_entry(&db, CardKey([9; 32])).unwrap().is_none());
    }

    #[test]
    fn catalog_source_credits_are_sorted_and_deduplicated_across_all_bindings() {
        let db = fixture();
        assert!(load_entry(&db, CardKey([1; 32])).unwrap().unwrap().sources.is_empty());
        db.execute_batch(
            "INSERT INTO source VALUES(2,'zebra.org'),(3,'alpha.org'),(4,'unbound.org');
            INSERT INTO book_source VALUES(1,1),(1,3),(2,1);
            UPDATE book SET source_id=2 WHERE row_id=2;
            INSERT INTO source_entry(source_id,entry_id,hosted_row_id,external_row_id) VALUES(1,1,1,2),(4,2,NULL,NULL);
            INSERT INTO source_entry_source VALUES(1,1,1),(1,1,3),(4,2,4);",
        )
        .unwrap();
        for (index, expected) in [(1, vec!["alpha.org", "example.org"]), (2, vec!["alpha.org", "example.org", "zebra.org"])] {
            let key = CardKey([index; 32]);
            assert_eq!(load_entry(&db, key).unwrap().unwrap().sources, expected);
        }
        // Invalid UTF-8 in a credited name must fail reads and recover after repair.
        db.execute_batch("UPDATE source SET name=CAST(X'80' AS TEXT) WHERE id=3").unwrap();
        assert!(super::super::visit_sources(&db, None, |_, _| {}).is_err());
        assert!(load_entry(&db, CardKey([1; 32])).is_err());
        db.execute_batch("UPDATE source SET name='alpha.org' WHERE id=3").unwrap();
        assert_eq!(load_entry(&db, CardKey([1; 32])).unwrap().unwrap().sources, ["alpha.org", "example.org"]);
    }

    #[test]
    fn corrupt_catalog_metadata_is_rejected_and_cached_reads_can_recover() {
        for corruption in ["UPDATE book_metadata SET metadata=X'ff'", "UPDATE book_metadata SET metadata=NULL"] {
            let db = fixture();
            let original: Vec<u8> = db.query_row("SELECT metadata FROM book_metadata WHERE book_row_id=1", [], |row| row.get(0)).unwrap();
            db.execute_batch(corruption).unwrap();
            assert!(load_entry(&db, CardKey([1; 32])).is_err(), "{corruption}");
            db.execute("UPDATE book_metadata SET metadata=?1", [original]).unwrap();
            let book = load_entry(&db, CardKey([1; 32])).unwrap().unwrap();
            assert_eq!(book.title, "Book 1");
        }
    }
}

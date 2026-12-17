//! Read-only point lookups, per-book merging and Audible. No provider clients or keys.

use crate::poisoned;
#[cfg(test)]
use crate::build::tests::snapshot_from;
use crate::schema::{self, now_ms};
use crate::*;
use metadata_contract::{authority_subjects::OPEN_LIBRARY_WORK_PROVIDER, AuthoritySubjectMatch, ClassificationEvidence, ClassificationMethod};

/// Older answer files may already contain a union of work and sibling codes.
/// Apply the same source priority while reading them; exact LCC remains first.
fn prefer_declared_work(connection: &Connection, matched: &mut RichWorkMetadataMatch) -> Result<(), MetadataError> {
    // Cached work classifications may be pooled from other editions in any
    // scheme. Keep edition-owned codes and re-read the declared work index;
    // stale BISAC/DDC unions must not bypass sibling support either.
    matched.classifications.retain(|c| c.source == EvidenceScope::ExactEdition);
    if matched.classifications.iter().any(|c| c.scheme == ClassificationScheme::LibraryOfCongress && c.source == EvidenceScope::ExactEdition && metadata_contract::classification_consensus_notation(c.scheme, &c.notation).is_some()) {
        return Ok(());
    }
    let Some(work) = matched.open_library_work_id.as_deref() else {
        matched.classifications.retain(|c| c.scheme != ClassificationScheme::LibraryOfCongress);
        return Ok(());
    };
    let raw: Option<Vec<u8>> =
        connection.query_row("SELECT codes FROM authority_title WHERE key=?1 AND source=?2 AND control_number=?3", params![format!("openlibrary-work:{work}"), OPEN_LIBRARY_WORK_PROVIDER, work], |r| r.get(0)).optional().map_err(error)?;
    let Some(raw) = raw else {
        // Old answers may label an inherited edition union as work evidence.
        // Without a declared work code it cannot bypass title/author consensus.
        matched.classifications.retain(|c| c.scheme != ClassificationScheme::LibraryOfCongress);
        return Ok(());
    };
    let mut declared: AuthoritySubjectMatch = serde_json::from_slice(&raw).map_err(error)?;
    if declared.provider_id != OPEN_LIBRARY_WORK_PROVIDER || declared.record_ids != [work] {
        return Err(MetadataError::from("declared work classification identity mismatch"));
    }
    declared.classifications.retain(|c| c.scheme == ClassificationScheme::LibraryOfCongress && metadata_contract::classification_consensus_notation(c.scheme, &c.notation).is_some());
    if declared.classifications.is_empty() {
        matched.classifications.retain(|c| c.scheme != ClassificationScheme::LibraryOfCongress);
        return Ok(());
    }
    for classification in &mut declared.classifications {
        classification.source = EvidenceScope::Work;
        classification.evidence = vec![ClassificationEvidence { method: ClassificationMethod::OpenLibraryDeclaredWorkLcc, isbn13: String::new(), open_library_work_id: work.into(), open_library_edition_id: String::new() }];
    }
    matched.classifications.retain(|c| c.scheme != ClassificationScheme::LibraryOfCongress);
    matched.classifications.extend(declared.classifications);
    Ok(())
}
use metadata_contract::books::{BookEnrichmentRequest, BookEnrichmentResponse, BookFacts, MAX_BOOKS_PER_REQUEST};
use std::sync::Mutex;

pub(crate) mod alternatives;
pub(crate) mod audible;
pub(crate) mod books;
pub(crate) mod covers;
pub(crate) mod http;
pub(crate) mod identity;
pub(crate) mod related_isbn;
pub(crate) mod resolution;
mod sibling_subjects;
mod source_subjects;
mod subject_identity;
mod work_editions;
mod works;
pub use works::WorkLookup;

#[derive(Clone)]
pub struct MetadataService {
    pub(crate) state: Arc<ServiceState>,
}
pub(crate) struct ServiceState {
    pub(crate) database: PathBuf,
    pub(crate) pool: Pool<SqliteConnectionManager>,
    pub(crate) works: Option<WorkLookup>,
    pub(crate) demand: Arc<Mutex<Connection>>,
    pub(crate) audible: audible::AudibleClient,
    pub(crate) snapshot: SnapshotDescription,
    pub(crate) schema_version: i64,
    pub(crate) descriptions_available: bool,
    pub(crate) started_at: Instant,
    pub(crate) books: EndpointMetrics,
    pub(crate) processed_items: AtomicU64,
    pub(crate) item_processing_duration_ms: AtomicU64,
}
impl MetadataService {
    /// Evaluate subject recovery without artwork or recording-provider requests.
    /// Answers are read-only; callers supply a separate scratch demand database.
    pub async fn evaluate_subjects(&self, facts: Vec<BookFacts>) -> Result<BookEnrichmentResponse, MetadataError> {
        if facts.iter().any(|book| book.needs_cover || book.recording.is_some()) {
            return Err(MetadataError::from("subject evaluation must disable covers and recording lookups"));
        }
        let mut results = Vec::with_capacity(facts.len());
        for chunk in facts.chunks(MAX_BOOKS_PER_REQUEST) {
            results.extend(self.enrich_books(BookEnrichmentRequest { books: chunk.to_vec() }).await?.results);
        }
        Ok(BookEnrichmentResponse { policy: books::POLICY.into(), results })
    }

    pub fn open(answers: &Path, demand: &Path) -> Result<Self, MetadataError> {
        Self::open_with_work_lookup(answers, demand, None)
    }

    pub fn open_with_work_lookup(answers: &Path, demand: &Path, works: Option<&Path>) -> Result<Self, MetadataError> {
        let answers = answers.canonicalize().map_err(error)?;
        let pool = crate::snapshot::pool(&answers)?;
        let c = pool.get().map_err(error)?;
        crate::snapshot::require_separate(&c, demand, "demand")?;
        let (version, date, built): (i64, String, i64) = c.query_row("SELECT schema_version,dump_date,built_at_ms FROM snapshot WHERE singleton=1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(error)?;
        if version != schema::ANSWER_VERSION {
            return Err(MetadataError::from(format!("unsupported answer schema {version}; expected {}", schema::ANSWER_VERSION)));
        }
        // Require a complete schema at startup instead of probing during requests.
        for sql in [
            "SELECT isbn13,answer FROM isbn_answer LIMIT 0",
            "SELECT work_id,text FROM work_description LIMIT 0",
            "SELECT key,edition_id,edition_match,work_match FROM edition_title_key LIMIT 0",
            "SELECT key,author_keys,source,control_number,codes FROM authority_title LIMIT 0",
            "SELECT edition_id,isbn13,work_id,title,subtitle,work_title,authors,publishers,book_year,classifications FROM edition_candidate LIMIT 0",
        ] {
            c.prepare(sql).map_err(error)?;
        }
        let descriptions_available = true;
        let works = works.map(WorkLookup::open).transpose()?;
        if works.as_ref().is_some_and(|works| works.dump_date != date) {
            return Err(MetadataError::from("work lookup dump date does not match the answer snapshot"));
        }
        if let Some(works) = &works {
            works.require_separate(demand)?;
        }
        drop(c);
        let d = Connection::open(demand).map_err(error)?;
        d.busy_timeout(Duration::from_secs(5)).map_err(error)?;
        d.execute_batch(schema::DEMAND).map_err(error)?;
        d.execute_batch("CREATE TABLE IF NOT EXISTS resolved_cover(id TEXT PRIMARY KEY NOT NULL, bytes BLOB NOT NULL); CREATE TABLE IF NOT EXISTS cover_miss(id TEXT PRIMARY KEY NOT NULL,retry_after_ms INTEGER NOT NULL)").map_err(error)?;
        if works.is_some() {
            sibling_subjects::prepare_taxonomy();
        }
        let demand = Arc::new(Mutex::new(d));
        let audible = audible::AudibleClient::with_persistent_cache(demand.clone());
        Ok(Self {
            state: Arc::new(ServiceState {
                database: answers,
                pool,
                works,
                demand,
                audible,
                snapshot: SnapshotDescription { dump_date: date, imported_at_ms: u64::try_from(built).map_err(error)? },
                schema_version: version,
                descriptions_available,
                started_at: Instant::now(),
                books: EndpointMetrics::default(),
                processed_items: AtomicU64::new(0),
                item_processing_duration_ms: AtomicU64::new(0),
            }),
        })
    }
    pub(crate) fn enrich_rich(&self, isbns: Vec<String>, needs_description: bool) -> Result<Vec<RichIsbnMetadataResult>, MetadataError> {
        crate::serve::http::validate_isbn_count(isbns.len())?;
        let c = self.state.pool.get().map_err(error)?;
        let mut q = c.prepare_cached("SELECT answer FROM isbn_answer WHERE isbn13=?1").map_err(error)?;
        let mut descriptions = needs_description.then(|| c.prepare_cached("SELECT text FROM work_description WHERE work_id=?1")).transpose().map_err(error)?;
        let mut results = Vec::with_capacity(isbns.len());
        for requested in isbns {
            let isbn = Isbn13::parse(&requested);
            let raw = isbn.map(|id| q.query_row([id], |r| r.get::<_, Vec<u8>>(0)).optional().map_err(error)).transpose()?.flatten();
            let mut answer = if let Some(raw) = raw {
                let stored: schema::StoredAnswer = serde_json::from_slice(&raw).map_err(error)?;
                let mut answer = stored.result;
                if answer.matches.len() != stored.description_works.len() {
                    return Err(MetadataError::from("answer has invalid description references"));
                }
                for (m, work) in answer.matches.iter_mut().zip(stored.description_works) {
                    if let Some(descriptions) = descriptions.as_mut() {
                        if let Some(work) = work {
                            m.description = Some(descriptions.query_row([work], |r| r.get(0)).map_err(error)?);
                        }
                    } else {
                        m.description = None;
                    }
                }
                answer
            } else {
                RichIsbnMetadataResult { requested_isbn: requested.clone(), canonical_isbn13: isbn.map(|isbn| isbn.to_string()), status: if isbn.is_some() { LookupStatus::NoMatch } else { LookupStatus::InvalidIsbn }, matches: vec![] }
            };
            for matched in &mut answer.matches {
                prefer_declared_work(&c, matched)?;
            }
            answer.requested_isbn = requested;
            if let Some(isbn) =
                isbn.filter(|_| !answer.matches.iter().flat_map(|m| &m.classifications).any(|c| c.scheme == ClassificationScheme::LibraryOfCongress && metadata_contract::classification_consensus_notation(c.scheme, &c.notation).is_some()))
            {
                let now = now_ms();
                self.state.demand.lock().map_err(poisoned)?.execute("INSERT INTO demand VALUES(?1,?2,?2,1) ON CONFLICT(isbn13) DO UPDATE SET last_seen_ms=excluded.last_seen_ms,requests=requests+1", params![isbn, now]).map_err(error)?;
            }
            results.push(answer);
        }
        Ok(results)
    }
    pub(crate) fn resolve_editions(&self, queries: Vec<EditionIdentityQuery>) -> Result<Vec<EditionIdentityResult>, MetadataError> {
        if queries.is_empty() || queries.len() > MAX_EDITION_QUERIES_PER_REQUEST {
            return Err(MetadataError::from(format!("between 1 and {MAX_EDITION_QUERIES_PER_REQUEST} edition queries are required")));
        }
        // Resolved works own both the declared-code and bounded edition paths.
        // Unresolved works can use independent authorities, never a broad edition search.
        let mut results = Vec::with_capacity(queries.len());
        for query in queries {
            identity::validate_query(&query)?;
            if let Some(result) = self.state.works.as_ref().map(|index| index.resolve_subjects(&query, &self.state.pool)).transpose()?.flatten() {
                results.push(result);
                continue;
            }
            results.push(identity::resolve_authority(&*self.state.pool.get().map_err(error)?, &query)?);
        }
        Ok(results)
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    #[test]
    fn descriptions_are_shared_but_exact_answers_and_requested_isbns_survive() {
        let dir = tempfile::tempdir().unwrap();
        let source = snapshot_from(
            dir.path(),
            &[serde_json::json!({"key":"/books/OL1M","works":[{"key":"/works/OL10W"}],"isbn_13":["9780306406157"]}), serde_json::json!({"key":"/books/OL2M","works":[{"key":"/works/OL10W"}],"isbn_13":["9780131103627"]})],
            &[serde_json::json!({"key":"/works/OL10W","description":"One shared description."})],
            &[],
        );
        let answers = dir.path().join("answers.sqlite");
        build_answers(&source, None, None, None, &answers).unwrap();
        let c = Connection::open(&answers).unwrap();
        assert_eq!(c.query_row("SELECT count(*) FROM work_description", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let raw: Vec<u8> = c.query_row("SELECT answer FROM isbn_answer WHERE isbn13=9780306406157", [], |r| r.get(0)).unwrap();
        let stored: schema::StoredAnswer = serde_json::from_slice(&raw).unwrap();
        assert!(stored.result.matches[0].description.is_none());
        assert_eq!(stored.description_works, vec![Some(10)]);
        let server = MetadataService::open(&answers, &dir.path().join("demand.sqlite")).unwrap();
        std::fs::remove_file(source).unwrap();
        let results = server.enrich_rich(vec!["0-306-40615-2".into(), "9780131103627".into()], true).unwrap();
        assert_eq!(results[0].requested_isbn, "0-306-40615-2");
        assert_eq!(results[0].canonical_isbn13.as_deref(), Some("9780306406157"));
        assert!(results.iter().all(|r| r.matches[0].description.as_deref() == Some("One shared description.")));
        assert!(server.state.pool.get().unwrap().execute("DELETE FROM isbn_answer", []).is_err());
    }
}

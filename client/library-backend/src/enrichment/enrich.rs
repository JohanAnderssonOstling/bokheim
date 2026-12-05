//! Asks the metadata server about books whose file facts it hasn't answered.

use futures_util::{StreamExt, stream::FuturesUnordered};
use library_database::EnrichmentCandidate;
use metadata_contract::books::{BookEnrichment, BookEnrichmentRequest, BookEnrichmentStatus, BookFacts, MAX_BOOKS_PER_REQUEST};

use crate::enrichment::{EnrichmentResult, LibraryResources, MetadataClient};
use content_address::BookId;

pub(crate) fn now() -> i64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

fn failed(key: String, detail: String) -> BookEnrichment {
    BookEnrichment { key, status: BookEnrichmentStatus::Failed, record: None, toc: None, cover: None, failure: None, detail }
}

impl LibraryResources {
    /// Drain each candidate page before reading another; commit each finished request.
    pub(crate) async fn enrich_books(&self, scope: Option<Vec<BookId>>) -> EnrichmentResult<()> {
        let mut after = None;
        loop {
            let owned_now = now();
            let owned_scope = scope.clone();
            let (candidates, next) = self.database.run(move |database| database.enrichment_candidates(owned_now, after.as_ref(), owned_scope.as_deref())).await?;
            let Some(next) = next else { break };
            after = Some(next);
            let mut requests = FuturesUnordered::new();
            let (audio, books): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|candidate| candidate.audiobook);
            let mut books = books.into_iter();
            while books.len() > 0 {
                requests.push(self.enrich_batch(books.by_ref().take(MAX_BOOKS_PER_REQUEST).collect()));
            }
            requests.extend(audio.into_iter().map(|book| self.enrich_batch(vec![book])));
            while let Some(result) = requests.next().await {
                result?;
            }
        }
        Ok(())
    }

    async fn enrich_batch(&self, candidates: Vec<EnrichmentCandidate>) -> EnrichmentResult<()> {
        let answers = lookup_enrichments(&self.metadata, candidates).await;
        let changed = self.database.run(move |database| database.record_enrichments(answers, now())).await?;
        if !changed.is_empty() {
            self.events.contents_changed();
        }
        for hash in changed {
            if let Err(error) = self.fill_cover(hash).await {
                log::warn!("cover for {hash} will retry: {error}");
            }
        }
        Ok(())
    }
}

/// Fetch and validate answers; the caller owns database commits and publication.
async fn lookup_enrichments(metadata: &MetadataClient, candidates: Vec<EnrichmentCandidate>) -> Vec<(BookId, String, BookEnrichment)> {
    // Keys are batch positions: no library identifier leaves the device.
    let (books, targets): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| {
            let readings = book_normalization::title_readings(&candidate.record, &candidate.filenames);
            let facts = BookFacts { key: index.to_string(), record: candidate.record, needs_description: candidate.needs_description, audiobook: candidate.audiobook, needs_cover: false, readings, recording: candidate.recording };
            (facts, (candidate.book_id, candidate.request_key))
        })
        .unzip();
    match metadata.books(&BookEnrichmentRequest { books }).await {
        Ok(response) => {
            let mut answered = vec![false; targets.len()];
            let mut answers = Vec::with_capacity(targets.len());
            for result in response.results {
                let Ok(index) = result.key.parse::<usize>() else { continue };
                let Some((book_id, request_key)) = targets.get(index) else { continue };
                if answered[index] || result.key != index.to_string() {
                    continue;
                }
                if result.failure.is_some() || result.status == BookEnrichmentStatus::Failed {
                    log::warn!("metadata lookup for {book_id} completed with {:?}: {}", result.failure, result.detail);
                }
                answered[index] = true;
                answers.push((*book_id, request_key.clone(), result));
            }
            for (index, (book_id, request_key)) in targets.iter().enumerate() {
                if !answered[index] {
                    log::warn!("metadata response omitted {book_id}; optional enrichment will retry");
                    answers.push((*book_id, request_key.clone(), failed(index.to_string(), "metadata response omitted the book".to_owned())));
                }
            }
            answers
        }
        Err(error) => {
            log::warn!("metadata server lookup failed; optional enrichment will retry: {error}");
            targets.into_iter().enumerate().map(|(index, (book_id, request_key))| (book_id, request_key, failed(index.to_string(), error.to_string()))).collect()
        }
    }
}

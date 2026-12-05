//! Missing cover art downloaded directly from external providers. Covers
//! are set once: art only fills a book that has none.

use content_address::BookId;
use cpu_contract::{ThumbnailBytes, cover};
use library_model::BlobKind;

use crate::enrichment::{EnrichmentResult, LibraryResources};

impl LibraryResources {
    /// Look up pending covers in bounded pages. Artwork publication owns its notifications.
    pub(crate) async fn fill_covers(&self, scope: Option<Vec<BookId>>) -> EnrichmentResult<()> {
        let mut after = None;
        loop {
            let scope = scope.clone();
            let candidates = self.database.run(move |database| database.enrichment_cover_candidates(after.as_ref(), scope.as_deref())).await?;
            let Some(last) = candidates.last() else { break };
            after = Some(*last);
            for hash in candidates {
                if let Err(error) = self.fill_cover(hash).await {
                    log::warn!("cover for {hash} will retry: {error}");
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn fill_cover(&self, hash: BookId) -> EnrichmentResult<()> {
        let Some((record, expected, body)) = self.database.run(move |database| database.enrichment_cover_input(&hash)).await? else { return Ok(()) };
        if self.storage.read_bytes(BlobKind::Thumbnail, &hash).await?.is_none() {
            if let Some(record) = record {
                let versions = match self.cover_client.book_cover(&record).await? {
                    Some(bytes) => Some(cover(&*self.cpu, bytes).await.map_err(|error| error.to_string())?),
                    None => None,
                };
                if self.apply_enriched_cover(hash, &expected, versions.as_ref()).await?.is_none() {
                    return Ok(());
                }
            }
        }
        self.database.run(move |database| database.mark_enrichment_cover_checked_if_current(&hash, body.as_deref())).await?;
        Ok(())
    }

    /// Stores fetched art only if the book still has no cover and its
    /// thumbnail work is unchanged since the fetch began. None means it changed.
    pub(crate) async fn apply_enriched_cover(&self, hash: BookId, expected: &Option<String>, versions: Option<&ThumbnailBytes>) -> EnrichmentResult<Option<bool>> {
        let storage = self.storage.clone();
        if self.database.run(move |database| database.thumbnail_work_state(&hash)).await? != *expected {
            return Ok(None);
        }
        let Some(versions) = versions else {
            return Ok(storage.read_bytes(BlobKind::Thumbnail, &hash).await?.is_none().then_some(false));
        };
        if !storage.write_missing_thumbnail_set(&hash, versions).await? {
            return Ok(None);
        }
        self.events.cover_changed(hash);
        Ok(self
            .database
            .run({
                let expected = (expected.as_deref()).map(str::to_owned);
                move |database| database.complete_thumbnail_if_current(&hash, expected.as_deref())
            })
            .await?
            .then_some(true))
    }
}

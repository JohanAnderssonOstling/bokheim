//! The device's enrichment lane: sends the file facts of books the metadata
//! server hasn't answered and stores its bibliographic answers. Missing artwork
//! is looked up and downloaded directly from cover providers on the device.

pub(crate) use crate::library::LibraryResources;
use content_address::BookId;

mod client;
mod cover_client;
mod covers;
mod enrich;

pub use client::MetadataClient;
pub use cover_client::CoverClient;

pub type EnrichmentResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

impl LibraryResources {
    pub(crate) async fn enrich(&self, scope: Option<Vec<BookId>>) -> EnrichmentResult<()> {
        let (metadata, covers) = futures_util::join!(self.enrich_books(scope.clone()), self.fill_covers(scope));
        metadata?;
        covers?;
        Ok(())
    }
}

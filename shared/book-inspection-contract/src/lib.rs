//! Inspection results shared by extractors, server ingestion, and client persistence.
//! No parsers, file handles, or inspection-version policy live here.
use book_model::{AudiobookTrack, BookRecord, BookTocEntry, ChapterOrigin, PdfReaderMetadata};
use content_address::{BookId, ContentHash};
use metadata_contract::audible::LookupRequest;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AudiobookMetadata {
    /// Original recording evidence, captured before bibliographic normalization.
    pub lookup: LookupRequest,
    #[serde(default)]
    pub tracks: Vec<AudiobookTrack>,
    pub chapter_origin: ChapterOrigin,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct InspectedBook {
    #[serde(default)]
    pub pdf: Option<PdfReaderMetadata>,
    pub metadata: BookRecord,
    pub audiobook: Option<AudiobookMetadata>,
    /// The book's own navigation document, kept rather than discarded:
    /// the detail page draws contents for books that have never been
    /// downloaded, and re-reading the file for every visit is not an option
    /// when the file may be remote. Empty where the format carries none — an
    /// M4B's chapters are audiobook metadata, which the audiobook path files as
    /// navigation of its own.
    #[serde(default)]
    pub toc: Vec<BookTocEntry>,
}

/// Geometry and navigation remain valid when only bibliographic extraction changes.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CachedPdfReader {
    pub metadata: PdfReaderMetadata,
    pub toc: Vec<BookTocEntry>,
}

/// Optional PDF provenance. These values never replace hashing the full file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PdfSourceIdentity {
    pub book_id: BookId,
    pub canonical_hash: Option<ContentHash>,
}

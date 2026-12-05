//! Book metadata, reading locations, annotations, and publication facts shared by clients and servers.

mod annotations;
mod audiobook;
pub mod book_format;
mod canonical;
mod chapter_read;
mod credits;
mod identifier;
mod language;
mod marc;
mod names;
mod normalized_rect;
mod pdf;
pub use normalized_rect::NormalizedRect;
pub use pdf::{PdfPageSize, PdfReaderMetadata, PdfStoredAnnotation, PdfStoredAnnotationKind};
mod reader_destination;
mod reading;
pub use reader_destination::ReaderDestination;
mod search_text;
mod text_search;
pub use text_search::{BookTextCheckpoint, BookTextIndex, BookTextLocation, BookTextMatch, BookTextPart, BookTextTarget};
mod location;
mod subject;
mod titles;
pub use location::BookLocation;
mod validation;
mod year;

pub use annotations::{parse_annotation_color, Annotation, AnnotationAnchor, AnnotationKind, AnnotationRecurrence, AnnotationSource, AnnotationStyle, PdfAnnotationAnchor, RecurringScope};
pub use audiobook::{audiobook_chapter_display_title, AudiobookChapter, ChapterOrigin};
pub use book_format::{BookFormat, BookKind};
pub use canonical::{canonical_doi, canonical_isbn, canonical_uuid, from_content_candidate, from_text};
pub use chapter_read::ChapterReadStatus;
pub use content_address::BookId;
pub use credits::{agent_id_from_migration_seed, AgentId, AudiobookTrack, AudiobookTrackIndex, AuthorId, BookDetails, BookMetadata, BookRecord, BookTocDocument, BookTocEntry, Contributor, ContributorId};
pub use identifier::{from_metadata_value, push_isbn, Identifier, Scheme, Scope};
pub use language::LanguageTag;
pub use marc::{marc_relator_code_from_metadata_role, MarcRelatorCode, AUTHOR_MARC_RELATOR_CODE, CONTRIBUTOR_MARC_RELATOR_CODE, NARRATOR_MARC_RELATOR_CODE};
pub use names::{comparison_key, given_name_first, looks_like_organization, recognized_suffix};
pub use reading::{layout_fraction_progress, page_progress, EpubCfi, EpubCfiScope, ReadProgress};
pub use search_text::{normalize_search_text, normalized_substring_match};
pub use subject::BookSubject;
pub use year::unique_book_year;

/// A non-negative Unix timestamp measured in milliseconds.
pub type UnixMillis = u64;

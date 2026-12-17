//! Values shared by the export workflow and its user interface.
use book_model::{Annotation, BookDetails, BookFormat, BookTocEntry};
use content_address::{BookId, ContentHash};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::{Uuid as DirId, Uuid as LibraryId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnnotationExportFormat {
    Markdown,
    Pdf,
    Foliate,
    Readest,
}

impl AnnotationExportFormat {
    pub fn supports_book(self, format: BookFormat) -> bool {
        match self {
            Self::Markdown => true,
            Self::Pdf => format == BookFormat::Pdf,
            Self::Foliate | Self::Readest => format == BookFormat::Epub,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationExportOptions {
    /// Final library export folder, independently editable from the default base.
    pub destination: PathBuf,
    pub formats: Vec<AnnotationExportFormat>,
    /// Reader formats update installed applications. False retains portable
    /// JSON output for transfers and explicit backend callers.
    #[serde(default = "install_readers_by_default")]
    pub install_readers: bool,
}

fn install_readers_by_default() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnnotationExportFailureKind {
    Busy,
    Unavailable,
    Changed,
    InvalidData,
    Identity,
    Unsupported,
    LimitExceeded,
    Io,
    Tracking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationExportFailure {
    pub kind: AnnotationExportFailureKind,
    /// Publication succeeded, but recording or flushing its result failed.
    pub file_written: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<operation_failure::Failure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationExportDestination {
    pub book_id: BookId,
    pub directory_id: DirId,
    pub format: AnnotationExportFormat,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnnotationExportPlacement {
    pub directory_id: DirId,
    pub relative_path: String,
    pub downloaded: bool,
    pub local_hash: Option<ContentHash>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnnotationExportBook {
    pub book_id: BookId,
    pub format: BookFormat,
    pub metadata: BookDetails,
    pub toc: Vec<BookTocEntry>,
    pub annotations: Vec<Annotation>,
    pub canonical_hash: Option<ContentHash>,
    pub placements: Vec<AnnotationExportPlacement>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnnotationExportPlan {
    pub library_id: LibraryId,
    pub items: Vec<AnnotationExportDestination>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AnnotationExportOutcome {
    Written,
    Failed(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnnotationExportResult {
    pub destination: AnnotationExportDestination,
    pub outcome: AnnotationExportOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AnnotationExportFailure>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AnnotationExportReport {
    pub results: Vec<AnnotationExportResult>,
}

impl AnnotationExportResult {
    pub fn file_written(&self) -> bool {
        matches!(self.outcome, AnnotationExportOutcome::Written) || self.failure.is_some_and(|failure| failure.file_written)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AnnotationExportSummary {
    pub written: usize,
    /// Failed exports that did not save a file.
    pub failed: usize,
    /// Includes files saved successfully whose finishing steps failed.
    pub has_errors: bool,
    pub readers_updated: bool,
    pub markdown_written: bool,
}

impl AnnotationExportReport {
    pub fn summary(&self) -> AnnotationExportSummary {
        let mut summary = AnnotationExportSummary::default();
        for result in &self.results {
            let written = result.file_written();
            if written {
                summary.written += 1;
                summary.markdown_written |= result.destination.format == AnnotationExportFormat::Markdown;
            } else {
                summary.failed += 1;
            }
            summary.has_errors |= matches!(result.outcome, AnnotationExportOutcome::Failed(_));
            summary.readers_updated |= matches!(result.destination.format, AnnotationExportFormat::Foliate | AnnotationExportFormat::Readest) && matches!(result.outcome, AnnotationExportOutcome::Written);
        }
        summary
    }
}

impl std::fmt::Display for AnnotationExportFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}", self.kind)
    }
}
impl operation_failure::Classified for AnnotationExportFailure {
    fn failure(&self) -> Option<operation_failure::Failure> {
        self.cause
    }
}

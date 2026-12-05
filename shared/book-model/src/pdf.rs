//! Ingestion output for a book identity and its PDF byte revision, independent
//! of a renderer.
use crate::{Annotation, AnnotationAnchor, AnnotationStyle, BookId, PdfAnnotationAnchor, NormalizedRect, parse_annotation_color};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PdfReaderMetadata {
    pub version: u32,
    pub book_id: BookId,
    pub pages: Vec<PdfPageSize>,
}

/// Display dimensions in PDF points, with intrinsic page rotation applied.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PdfPageSize {
    pub width_points: f32,
    pub height_points: f32,
}

impl PdfReaderMetadata {
    /// Validate identity and page geometry; encoded size is bounded by the storage codec.
    pub fn valid_for(&self, book_id: &BookId) -> bool {
        self.version == 2
            && self.book_id == *book_id
            && !self.pages.is_empty()
            && self.pages.len() <= 32767
            && self.pages.iter().all(|p| p.width_points.is_finite() && p.height_points.is_finite() && p.width_points > 0.0 && p.height_points > 0.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfStoredAnnotation {
    pub page_index: usize,
    pub index: usize,
    pub kind: PdfStoredAnnotationKind,
    /// Rectangles in the same normalized display coordinates as text selection.
    pub rects: Vec<NormalizedRect>,
    pub color: String,
    pub text: String,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PdfStoredAnnotationKind {
    Highlight,
    Underline,
    Squiggly,
    Strikethrough,
    Note,
}

impl PdfStoredAnnotation {
    /// Project a mark discovered during page rendering without
    /// adopting it as a user-created annotation. The source record retains its
    /// PDF kind and source index; the projection keeps its external identity.
    /// Invalid colors are rejected.
    pub fn to_annotation(&self, book: BookId) -> Option<Annotation> {
        self.color.strip_prefix('#').filter(|hex| hex.len() == 6)?;
        let color = parse_annotation_color(&self.color).ok().flatten()?;
        Some(Annotation {
            kind: crate::AnnotationKind::Passage,
            source: crate::AnnotationSource::EmbeddedPdf { index: u32::try_from(self.index).ok()?, kind: self.kind },
            recurrence: None,
            id: format!("pdf:{book}:{}:{}", self.page_index, self.index),
            book_id: book,
            anchor: AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(self.page_index as u32, self.rects.clone())),
            exact_text: self.text.clone(),
            style: match self.kind {
                PdfStoredAnnotationKind::Underline => AnnotationStyle::Underline,
                PdfStoredAnnotationKind::Squiggly => AnnotationStyle::Squiggly,
                PdfStoredAnnotationKind::Strikethrough => AnnotationStyle::Strikethrough,
                _ => AnnotationStyle::Highlight,
            },
            color,
            note: self.note.clone(),
            created_at: 0,
            modified_at: 0,
            toc_ordinal: None,
            progress: None,
            deleted: false,
        })
    }
}

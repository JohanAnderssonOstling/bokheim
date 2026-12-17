use crate::{EpubCfi, EpubCfiScope, NormalizedRect, ReadProgress, UnixMillis};
use content_address::BookId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationStyle {
    Highlight,
    Underline,
    Squiggly,
    Strikethrough,
}

/// Parse the opaque CSS color subset used by reader annotation files. Unknown
/// spellings return None; malformed numeric components return their parse error.
pub fn parse_annotation_color(value: &str) -> Result<Option<u32>, std::num::ParseIntError> {
    let named = match value {
        "yellow" => Some(0xffff00),
        "orange" => Some(0xffa500),
        "red" => Some(0xff0000),
        "magenta" | "fuchsia" => Some(0xff00ff),
        "aqua" | "cyan" => Some(0x00ffff),
        "lime" => Some(0x00ff00),
        "blue" => Some(0x0000ff),
        "green" => Some(0x008000),
        "black" => Some(0),
        "white" => Some(0xffffff),
        _ => None,
    };
    if named.is_some() {
        return Ok(named);
    }
    if let Some(hex) = value.strip_prefix('#') {
        let hex = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect::<String>() } else { hex.into() };
        if hex.len() == 6 {
            return u32::from_str_radix(&hex, 16).map(Some);
        }
    }
    if let Some(rgb) = value.strip_prefix("rgb(").or_else(|| value.strip_prefix("rgba(")).and_then(|value| value.strip_suffix(')')) {
        let components = rgb.split(',').map(str::trim).collect::<Vec<_>>();
        if components.len() == 3 || (components.len() == 4 && components[3] == "1") {
            let mut color = 0;
            for component in &components[..3] {
                color = (color << 8) | component.parse::<u8>()? as u32;
            }
            return Ok(Some(color));
        }
    }
    Ok(None)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PdfAnnotationAnchor {
    pub page_index: u32,
    pub rects: Vec<NormalizedRect>,
}

impl PdfAnnotationAnchor {
    pub fn new(page_index: u32, rects: Vec<NormalizedRect>) -> Self {
        Self { page_index, rects }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum AnnotationAnchor {
    EpubCfi { cfi: EpubCfi },
    Pdf(PdfAnnotationAnchor),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum RecurringScope {
    Chapter,
    Book,
    Library,
}

impl AnnotationAnchor {
    /// An explicit reader-opening destination. Keeps publication-CFI versioning
    /// and PDF rectangles intact across the browser/reader boundary.
    pub fn open_target(&self) -> Option<String> {
        serde_json::to_string(self).ok().map(|body| format!("annotation-location:{body}"))
    }

    pub fn from_open_target(target: &str) -> Option<Self> {
        serde_json::from_str(target.strip_prefix("annotation-location:")?).ok()
    }

    pub fn epub_publication_cfi(cfi: impl Into<String>) -> Self {
        // Distinguish publication addresses from document-relative locations.
        Self::EpubCfi { cfi: EpubCfi::new(cfi, EpubCfiScope::Publication) }
    }
    pub fn is_epub_publication_cfi(&self) -> bool {
        matches!(self, Self::EpubCfi { cfi } if cfi.scope() == EpubCfiScope::Publication)
    }
    pub fn epub_cfi(cfi: impl Into<String>) -> Self {
        Self::EpubCfi { cfi: EpubCfi::new(cfi, EpubCfiScope::Document) }
    }
    pub fn epub_cfi_value(&self) -> Option<&str> {
        match self {
            Self::EpubCfi { cfi } => Some(cfi.as_str()),
            Self::Pdf(_) => None,
        }
    }
    pub fn pdf_anchor(&self) -> Option<&PdfAnnotationAnchor> {
        match self {
            Self::EpubCfi { .. } => None,
            Self::Pdf(anchor) => Some(anchor),
        }
    }
}

/// A reader annotation: what is marked, how it looks, and its sync state.
/// The same value is synchronized, stored as the database row's blob, and
/// handed to the readers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Annotation {
    pub id: String,
    pub book_id: BookId,
    pub anchor: AnnotationAnchor,
    pub recurrence: Option<AnnotationRecurrence>,
    pub kind: AnnotationKind,
    pub source: AnnotationSource,
    pub exact_text: String,
    pub style: AnnotationStyle,
    /// `0xRRGGBB`.
    pub color: u32,
    pub note: String,
    pub created_at: UnixMillis,
    /// Required for bookmarks; optional for annotations.
    /// For bookmarks in a book without a TOC, zero denotes the whole book.
    pub toc_ordinal: Option<i64>,
    pub progress: Option<ReadProgress>,
    pub modified_at: UnixMillis,
    pub deleted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum AnnotationKind {
    Passage,
    Bookmark { name: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum AnnotationSource {
    User,
    EmbeddedPdf { index: u32, kind: crate::PdfStoredAnnotationKind },
}

/// Repeated text matching, separate from the annotation's creation passage.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnnotationRecurrence {
    pub scope: RecurringScope,
    pub aliases: Vec<String>,
}

/// Why an alias was not added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasError {
    Empty,
    AlreadyMatches,
}

/// Recurring phrases compare with runs of whitespace collapsed to one space.
fn normalize_phrase(phrase: &str) -> String {
    phrase.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl AnnotationRecurrence {
    pub fn new(scope: RecurringScope) -> Self {
        Self { scope, aliases: Vec::new() }
    }
}

impl Annotation {
    pub fn recurring_scope(&self) -> Option<RecurringScope> {
        self.recurrence.as_ref().map(|recurrence| recurrence.scope)
    }

    pub fn recurring_aliases(&self) -> &[String] {
        self.recurrence.as_ref().map_or(&[], |recurrence| recurrence.aliases.as_slice())
    }

    /// Adds the alias with its whitespace collapsed, unless it is empty or
    /// already matches the passage or another alias.
    pub fn add_recurring_alias(&mut self, alias: &str) -> Result<(), AliasError> {
        let alias = normalize_phrase(alias);
        if alias.is_empty() || alias.contains('\0') {
            return Err(AliasError::Empty);
        }
        if self.recurring_phrases().any(|phrase| normalize_phrase(phrase).to_lowercase() == alias.to_lowercase()) {
            return Err(AliasError::AlreadyMatches);
        }
        if let Some(recurrence) = &mut self.recurrence {
            recurrence.aliases.push(alias);
        }
        Ok(())
    }

    pub fn remove_recurring_alias(&mut self, index: usize) {
        if let Some(recurrence) = self.recurrence.as_mut().filter(|recurrence| index < recurrence.aliases.len()) {
            recurrence.aliases.remove(index);
        }
    }

    pub fn recurring_phrases(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.exact_text.as_str()).chain(self.recurring_aliases().iter().map(String::as_str))
    }

    pub fn bookmark_name(&self) -> Option<&str> {
        match &self.kind {
            AnnotationKind::Bookmark { name } => Some(name),
            AnnotationKind::Passage => None,
        }
    }

    pub fn set_bookmark_name(&mut self, value: String) {
        if let AnnotationKind::Bookmark { name } = &mut self.kind {
            *name = value;
        }
    }

    pub fn is_bookmark(&self) -> bool {
        matches!(self.kind, AnnotationKind::Bookmark { .. })
    }

    pub fn is_external_pdf_annotation(&self) -> bool {
        matches!(self.source, AnnotationSource::EmbeddedPdf { .. })
    }

    pub fn validate(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let AnnotationAnchor::EpubCfi { cfi } = &self.anchor {
            cfi.validate_anchor()?;
        }
        if self.is_bookmark() && (self.recurrence.is_some() || self.toc_ordinal.is_none()) {
            return Err("bookmarks require a TOC ordinal and cannot recur".into());
        }
        if self.is_external_pdf_annotation() && (self.is_bookmark() || self.anchor.pdf_anchor().is_none()) {
            return Err("embedded PDF marks require a PDF passage".into());
        }
        if self.recurrence.is_some() {
            if self.exact_text.trim().is_empty() {
                return Err("recurring annotations require text".into());
            }
            let mut phrases = HashSet::from([normalize_phrase(&self.exact_text).to_lowercase()]);
            for alias in self.recurring_aliases() {
                if alias.is_empty() || alias.contains('\0') || normalize_phrase(alias) != *alias || !phrases.insert(alias.to_lowercase()) {
                    return Err("recurring aliases must be distinct, non-empty names or phrases".into());
                }
            }
        }
        if self.created_at > i64::MAX as u64 || self.modified_at > i64::MAX as u64 {
            return Err("annotation timestamps exceed the database range".into());
        }
        if self.toc_ordinal.is_some_and(|ordinal| ordinal < 0) {
            return Err("annotation TOC ordinal must be non-negative".into());
        }
        if self.color > 0xff_ffff {
            return Err("annotation colour must be 0xRRGGBB".into());
        }
        Ok(())
    }
}

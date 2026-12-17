use serde::{Deserialize, Serialize};
use std::{fmt, io};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum EpubCfiScope {
    Document,
    Publication,
}

/// One CFI representation. Its scope is independent of its textual address;
/// reading positions admit bounded shape, while anchors require balanced syntax.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct EpubCfi {
    value: String,
    scope: EpubCfiScope,
}

fn invalid_epub_cfi() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "reading position must be a bounded, well-formed EPUB CFI")
}

impl EpubCfi {
    /// Retain the supplied address for validation at the receiving boundary.
    pub fn new(value: impl Into<String>, scope: EpubCfiScope) -> Self {
        Self { value: value.into(), scope }
    }

    pub fn parse(value: &str) -> io::Result<Self> {
        Self::parse_with_scope(value, EpubCfiScope::Document)
    }

    pub fn parse_with_scope(value: &str, scope: EpubCfiScope) -> io::Result<Self> {
        let cfi = Self::new(value, scope);
        cfi.validate_anchor()?;
        Ok(cfi)
    }

    pub fn validate_reading(&self) -> io::Result<()> {
        if valid_epub_cfi_shape(&self.value) { Ok(()) } else { Err(invalid_epub_cfi()) }
    }

    pub fn validate_anchor(&self) -> io::Result<()> {
        if valid_cfi(&self.value) { Ok(()) } else { Err(invalid_epub_cfi()) }
    }

    pub fn scope(&self) -> EpubCfiScope {
        self.scope
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }

    pub fn into_string(self) -> String {
        self.value
    }
}

fn valid_cfi(value: &str) -> bool {
    if !valid_epub_cfi_shape(value) {
        return false;
    }
    let mut depth = 0_i32;
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '^' {
            escaped = true;
            continue;
        }
        match character {
            '[' => depth += 1,
            ']' if depth == 0 => return false,
            ']' => depth -= 1,
            _ => {}
        }
    }
    depth == 0 && !escaped
}

fn valid_epub_cfi_shape(value: &str) -> bool {
    if value.len() > 8 * 1024 || value.trim() != value || value.chars().any(char::is_control) {
        return false;
    }
    value.strip_prefix("epubcfi(").and_then(|value| value.strip_suffix(')')).is_some_and(|inner| !inner.is_empty())
}

/// How far through the book a position is, on the shared 0–100 progress
/// scale that reading positions and annotations both store. Each format counts the
/// page being read as reached, so the last page is 100.
pub fn page_progress(page_index: usize, page_count: usize) -> f32 {
    if page_count == 0 { 0.0 } else { (page_index.saturating_add(1) as f32 / page_count as f32 * 100.0).clamp(0.0, 100.0) }
}

/// The same scale for a reflowed book, whose renderer reports a 0–1 layout
/// fraction.
pub fn layout_fraction_progress(fraction: f32) -> f32 {
    fraction.clamp(0.0, 1.0) * 100.0
}

impl fmt::Display for EpubCfi {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(formatter)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct ReadProgress(f32);

fn invalid_read_progress() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "reading progress must be finite and between 0 and 100")
}

impl ReadProgress {
    pub const ZERO: Self = Self(0.0);
    pub const COMPLETE: Self = Self(100.0);

    pub fn new(value: f32) -> io::Result<Self> {
        if value.is_finite() && (0.0..=100.0).contains(&value) { Ok(Self(value)) } else { Err(invalid_read_progress()) }
    }

    pub fn value(self) -> f32 {
        self.0
    }
}

impl serde::Serialize for ReadProgress {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f32(self.0)
    }
}

impl<'de> serde::Deserialize<'de> for ReadProgress {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = <f32 as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epub_cfi_rejects_legacy_numbers_and_malformed_delimiters() {
        assert_eq!(EpubCfi::parse("epubcfi(/6/4[id]!/4/2/1:25)").unwrap().as_str(), "epubcfi(/6/4[id]!/4/2/1:25)");
        assert!(EpubCfi::parse("0").is_err());
        assert!(EpubCfi::parse("epubcfi()").is_err());
        assert!(EpubCfi::parse("epubcfi(/6/4[open)").is_err());
        assert!(EpubCfi::parse(" epubcfi(/6/4)").is_err());
    }
}

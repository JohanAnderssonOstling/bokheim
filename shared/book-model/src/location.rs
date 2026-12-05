//! One address model for contents, reader navigation and saved positions.
use crate::{BookFormat, BookKind, EpubCfi, EpubCfiScope};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum BookLocation {
    Document(String),
    Epub(EpubCfi),
    Page(u32),
    Audiobook(u64),
}

impl Default for BookLocation {
    fn default() -> Self {
        Self::Document(String::new())
    }
}
impl From<String> for BookLocation {
    fn from(href: String) -> Self {
        Self::Document(href)
    }
}
impl From<&str> for BookLocation {
    fn from(href: &str) -> Self {
        Self::Document(href.to_owned())
    }
}

impl BookLocation {
    pub fn start(format: BookFormat) -> Self {
        match format.kind() {
            BookKind::Text => Self::Epub(EpubCfi::new("epubcfi(/6/2)", EpubCfiScope::Document)),
            BookKind::Pdf | BookKind::Comic => Self::Page(0),
            BookKind::Audio => Self::Audiobook(0),
        }
    }

    pub fn document(&self) -> Option<&str> {
        match self {
            Self::Document(href) => Some(href),
            _ => None,
        }
    }
    pub fn page_index(&self) -> Option<u32> {
        match self {
            Self::Page(page) => Some(*page),
            _ => None,
        }
    }
    pub fn audiobook_position(&self) -> Option<u64> {
        match self {
            Self::Audiobook(millis) => Some(*millis),
            _ => None,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.document().is_some_and(str::is_empty)
    }

    pub fn validate(&self) -> io::Result<()> {
        match self {
            Self::Epub(cfi) => cfi.validate_reading(),
            Self::Document(href) if href.len() > 16384 || href.chars().any(char::is_control) => Err(io::Error::new(io::ErrorKind::InvalidData, "invalid document address")),
            _ => Ok(()),
        }
    }
}

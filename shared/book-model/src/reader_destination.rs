//! Typed destinations after decoding persisted contents and search targets.

use crate::{AnnotationAnchor, BookLocation, BookTextTarget};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ReaderDestination {
    Target(BookLocation),
    Annotation(AnnotationAnchor),
    Text(BookTextTarget),
}

impl ReaderDestination {
    /// A valid explicit page destination takes precedence over resume state.
    pub fn initial_page(destination: Option<&Self>, saved: Option<&BookLocation>) -> usize {
        let requested = match destination {
            Some(Self::Target(target)) => target.page_index().map(|page| page as usize),
            Some(Self::Annotation(anchor)) => anchor.pdf_anchor().map(|anchor| anchor.page_index as usize),
            _ => None,
        };
        requested.or_else(|| saved.and_then(BookLocation::page_index).map(|page| page as usize)).unwrap_or(0)
    }

    pub fn audiobook_position(&self) -> Option<u64> {
        match self {
            Self::Target(target) => target.audiobook_position(),
            _ => None,
        }
    }
}

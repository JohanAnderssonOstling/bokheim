//! Typed classification provenance for storage and policy decisions.
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ClassificationProvider {
    LibraryOfCongress,
    Wikidata,
    OpenLibraryWork,
}

impl ClassificationProvider {
    pub fn from_provider_id(value: &str) -> Option<Self> {
        match value {
            "library_of_congress" => Some(Self::LibraryOfCongress),
            "wikidata" => Some(Self::Wikidata),
            "openlibrary_work" => Some(Self::OpenLibraryWork),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ClassificationMethod {
    TitleAuthor {
        provider: ClassificationProvider,
        record_id: String,
    },
    LibraryOfCongressIsbn {
        record_id: String,
    },
    LibraryThingIsbn {
        work_id: String,
    },
    WikidataDirect {
        entity: String,
        property: String,
    },
    DirectEditionLcc {
        notation: String,
    },
    /// Older answers carried a display label, rather than weighted support.
    SiblingSubjectConsensus {
        support: String,
    },
    OpenLibraryDeclaredWorkLcc,
    VerifiedMatchingEditions,
    VerifiedYearVariants,
    VerifiedShortCreditEdition,
    VerifiedFilenameSurnameTitle,
    VerifiedUniqueTitle,
    LocalPrintIsbnVerifiedTitleAuthor,
    LocalIsbnReference,
    LocalTitleAuthorAfterIsbnMiss,
    Unknown(String),
}

impl fmt::Display for ClassificationMethod {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

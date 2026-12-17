//! Title normalization shared by inspection and library ingestion.
use crate::{AUTHOR_MARC_RELATOR_CODE, BookDetails, Contributor, normalize_search_text};

impl BookDetails {
    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    pub fn set_subtitle(&mut self, subtitle: &str) {
        let subtitle = subtitle.trim();
        self.subtitle = (!subtitle.is_empty()).then(|| subtitle.to_owned());
    }

    /// A known subtitle wins: strip a title suffix that already restates it.
    /// Otherwise split once on the first colon, retaining further colons in
    /// the subtitle.
    pub fn normalize_title(&mut self) {
        let original = self.title.trim().to_owned();
        if let Some(subtitle) = self.subtitle.as_deref() {
            if let Some(prefix) = original.strip_suffix(subtitle).and_then(|prefix| prefix.trim_end().strip_suffix(':')) {
                if !prefix.trim().is_empty() {
                    self.title = prefix.trim().to_owned();
                }
            }
            return;
        }
        let Some((main, tail)) = original.split_once(':') else { return };
        let (main, tail) = (main.trim(), tail.trim());
        if main.is_empty() || tail.is_empty() {
            return;
        }
        self.subtitle = Some(tail.to_owned());
        self.title = main.to_owned();
    }
}

/// Display name used when a book has no title.
pub fn display_title(title: Option<&str>) -> &str {
    title.filter(|title| !title.trim().is_empty()).unwrap_or("Untitled")
}

/// Normalized title and subtitle used for search and alphabetical order.
pub fn search_title(title: Option<&str>, subtitle: Option<&str>) -> String {
    let title = display_title(title);
    match subtitle {
        Some(subtitle) => normalize_search_text(&format!("{title}: {subtitle}")),
        None => normalize_search_text(title),
    }
}

/// Display authors, search title, and search authors in the supplied credit order.
pub fn browse_text<'a>(title: Option<&str>, subtitle: Option<&str>, credits: impl Iterator<Item = &'a Contributor>) -> (String, String, String) {
    let author = credits.filter(|credit| credit.role_code() == AUTHOR_MARC_RELATOR_CODE).map(Contributor::name).collect::<Vec<_>>().join(", ");
    let search_author = normalize_search_text(&author);
    (author, search_title(title, subtitle), search_author)
}

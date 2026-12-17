use std::{collections::BTreeSet, ops::Range};

/// Normalizes an ISBN-10 or ISBN-13 to a compact, checksum-verified form.
pub fn canonical_isbn(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value.strip_prefix("urn:isbn:").or_else(|| value.strip_prefix("URN:ISBN:")).unwrap_or(value);
    let compact = value.chars().filter(|character| !matches!(character, '-' | ' ')).map(|character| character.to_ascii_uppercase()).collect::<String>();
    let bytes = compact.as_bytes();
    let valid = match bytes.len() {
        10 => {
            bytes[..9].iter().all(u8::is_ascii_digit)
                && (bytes[9].is_ascii_digit() || bytes[9] == b'X')
                && bytes.iter().enumerate().map(|(index, byte)| u32::from(if *byte == b'X' { 10 } else { *byte - b'0' }) * (10 - index as u32)).sum::<u32>() % 11 == 0
        }
        13 => bytes.iter().all(u8::is_ascii_digit) && bytes.iter().enumerate().map(|(index, byte)| u32::from(*byte - b'0') * if index % 2 == 0 { 1 } else { 3 }).sum::<u32>() % 10 == 0,
        _ => false,
    };
    valid.then_some(compact)
}

/// Normalizes a DOI, stripping resolver URL prefixes, to its bare value.
pub fn canonical_doi(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let value = lower
        .strip_prefix("https://doi.org/")
        .or_else(|| lower.strip_prefix("http://doi.org/"))
        .or_else(|| lower.strip_prefix("https://dx.doi.org/"))
        .or_else(|| lower.strip_prefix("http://dx.doi.org/"))
        .or_else(|| lower.strip_prefix("doi:"))
        .unwrap_or(&lower);
    let valid = value.starts_with("10.")
        && value.split_once('/').is_some_and(|(registrant, suffix)| (4..=9).contains(&registrant[3..].len()) && registrant[3..].bytes().all(|byte| byte.is_ascii_digit()) && !suffix.is_empty())
        && !value.bytes().any(|byte| byte.is_ascii_whitespace());
    valid.then_some(value.to_owned())
}

/// Normalizes a UUID, accepting an optional `urn:uuid:` prefix.
pub fn canonical_uuid(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let value = lower.strip_prefix("urn:uuid:").unwrap_or(&lower);
    uuid::Uuid::parse_str(value).ok().map(|value| value.hyphenated().to_string())
}

/// Select the boundary and overlap rules for ISBN extraction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IsbnSource {
    /// Accept an attached ISBN label and retain the longest non-overlapping match.
    Text,
    /// Reject attached labels and retain each valid source span.
    Filename,
}

/// A canonical ISBN and its byte range in the source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsbnMatch {
    pub isbn: String,
    pub range: Range<usize>,
}

pub(crate) fn isbn_separator(character: char) -> bool {
    character.is_whitespace() || matches!(character, '-' | '\u{00ad}' | '\u{2010}'..='\u{2015}')
}

/// Extract complete ISBNs and retain their original UTF-8 byte ranges.
pub fn isbn_matches(value: &str, source: IsbnSource) -> Vec<IsbnMatch> {
    let chars = value.char_indices().collect::<Vec<_>>();
    let separator = |c: char| match source {
        IsbnSource::Text => c.is_whitespace() || matches!(c, '-' | '‐' | '‑' | '–'),
        IsbnSource::Filename => isbn_separator(c),
    };
    let mut found = Vec::new();
    let mut consumed_until = 0;
    for (index, &(start, character)) in chars.iter().enumerate() {
        if start < consumed_until || !character.is_ascii_digit() {
            continue;
        }
        let isbn_label = source == IsbnSource::Text && index >= 4 && chars[index - 4..index].iter().map(|(_, c)| c).collect::<String>().eq_ignore_ascii_case("isbn") && (index == 4 || !chars[index - 5].1.is_alphanumeric());
        if index > 0 && chars[index - 1].1.is_alphanumeric() && !isbn_label {
            continue;
        }
        // A hyphen inside a longer numeric token is not a new ISBN boundary.
        if index > 1 && separator(chars[index - 1].1) && !chars[index - 1].1.is_whitespace() && chars[index - 2].1.is_ascii_digit() {
            continue;
        }
        let mut compact = String::new();
        let mut candidate = None;
        for (position, &(offset, next)) in chars[index..].iter().enumerate() {
            if next.is_ascii_digit() || matches!(next, 'x' | 'X') {
                compact.push(next);
            } else if separator(next) {
                continue;
            } else {
                break;
            }
            if compact.len() > 13 {
                break;
            }
            let boundary = chars.get(index + position + 1).is_none_or(|(_, c)| !c.is_alphanumeric() && !(separator(*c) && !c.is_whitespace()));
            if !boundary || !(compact.len() == 10 || (compact.len() == 13 && (compact.starts_with("978") || compact.starts_with("979")))) {
                continue;
            }
            if let Some(isbn) = canonical_isbn(&compact).filter(|isbn| source == IsbnSource::Text || !isbn.bytes().all(|c| c == b'0')) {
                let entry = IsbnMatch { isbn, range: start..offset + next.len_utf8() };
                match source {
                    IsbnSource::Text => candidate = Some(entry),
                    IsbnSource::Filename => found.push(entry),
                }
            }
        }
        if let Some(entry) = candidate {
            consumed_until = entry.range.end;
            found.push(entry);
        }
    }
    found
}

/// Extract complete, checksum-valid ISBNs from metadata text.
/// Keep the original ISBN-10/13 form and return each value once.
pub fn from_text(text: &str) -> Vec<String> {
    isbn_matches(text, IsbnSource::Text).into_iter().map(|entry| entry.isbn).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Accept a complete ISBN candidate from extracted book content.
///
/// Content readers may normalize layout whitespace and Unicode dash variants
/// before calling this function. It deliberately rejects placeholder values
/// and ISBN-13 values outside the ISBN prefixes.
pub fn from_content_candidate(value: &str) -> Option<String> {
    let raw: String = value.chars().filter(|c| !isbn_separator(*c)).collect();
    canonical_isbn(&raw).filter(|isbn| (isbn.len() == 10 || isbn.starts_with("978") || isbn.starts_with("979")) && isbn != "0000000000" && isbn != "0000000000000")
}

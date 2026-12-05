//! Applies Audiobookshelf-style text NFO fields to the common audiobook model.

use super::{author_credit, recording_book};
use book_model::BookRecord;
use metadata_contract::audible::RecordingEvidence;
use crate::MetadataResult;

fn year(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    (raw.len() == 4 && raw.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| raw.parse::<i32>().ok())
        .flatten()
        .filter(|year| (1000..=2100).contains(year))
}

fn names(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(';').map(str::trim).filter(|part| !part.is_empty())
}

pub(super) fn apply(input: &str, metadata: &mut BookRecord, recording: &mut RecordingEvidence) -> MetadataResult<()> {
    let mut book_year = None;
    let mut language = None;
    let mut genres = Vec::new();
    let mut description_lines = Vec::new();
    let mut description_section = false;
    let mut replaced_authors = false;
    let mut replaced_narrators = false;
    let mut replaced_publishers = false;
    let mut replaced_asins = false;
    let mut replaced_isbns = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("Book Description") {
            description_section = true;
            continue;
        }
        if description_section {
            if !trimmed.chars().all(|character| character == '=') { description_lines.push(line); }
            continue;
        }
        let Some((key, raw)) = line.split_once(':') else { continue };
        let raw = raw.trim();
        if raw.is_empty() { continue; }
        match key.trim().to_ascii_lowercase().as_str() {
            "title" => metadata.title = raw.to_owned(),
            "subtitle" => recording.subtitle = Some(raw.to_owned()),
            "author" | "authors" => {
                if !replaced_authors { metadata.contributors.clear(); replaced_authors = true; }
                metadata.contributors.extend(names(raw).filter_map(|name| author_credit(name.to_owned()).ok()));
            },
            "read by" | "narrator" | "narrators" => {
                if !replaced_narrators { recording.narrators.clear(); replaced_narrators = true; }
                recording.narrators.extend(names(raw).map(str::to_owned));
            },
            "publisher" => {
                if !replaced_publishers { recording.publishers.clear(); replaced_publishers = true; }
                recording.publishers.push(raw.to_owned());
            },
            "description" => metadata.description = raw.to_owned(),
            "asin" if raw.len() == 10 && raw.bytes().all(|byte| byte.is_ascii_alphanumeric()) => {
                if !replaced_asins { recording.asins.clear(); replaced_asins = true; }
                recording.asins.push(raw.to_ascii_uppercase());
            },
            "isbn" => {
                if let Some(isbn) = book_model::from_metadata_value(raw) {
                    if !replaced_isbns { recording.isbns.clear(); replaced_isbns = true; }
                    recording.isbns.push(isbn);
                }
            },
            "language" => language = book_model::LanguageTag::parse(raw).ok(),
            "release date" => { recording.recording_release_date = Some(raw.to_owned()); recording.recording_release_year = None; },
            "release year" => {
                if let Some(parsed) = year(raw) { recording.recording_release_year = Some(parsed); recording.recording_release_date = None; }
            },
            "publication year" | "publish year" => book_year = year(raw),
            "genre" | "genres" => genres.extend(raw.split(',').map(str::trim).filter(|genre| !genre.is_empty()).map(str::to_owned)),
            _ => {},
        }
    }
    if !description_lines.is_empty() {
        let description = description_lines.join("\n").trim().to_owned();
        if !description.is_empty() { metadata.description = description; }
    }
    let mut book = recording_book(recording)?;
    if let Some(language) = language { book.languages.push(language); }
    book.year = book_year;
    for genre in genres {
        if let Ok(subject) = book_model::BookSubject::new(None, genre, "nfo:genre", None, None) { book.subjects.push(subject); }
    }
    metadata.book = book;
    Ok(())
}

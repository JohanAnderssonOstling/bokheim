//! Readest source files use ordinary ingestion; saved reader state is applied afterward.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::LibraryError;
use book_inspection::InspectedBook;
use book_model::{Annotation, BookFormat, BookLocation, ChapterReadStatus, ReadProgress};
use content_address::BookId;
use library_database::transfer::ReaderImportState;
use library_model::filenames;
use library_replica::ReadingPositionState;
use reader_interop::{annotation_id, decode_annotation, ReaderFormat};
use serde::{de::Error, Deserialize, Deserializer};
use serde_json::Value;

use crate::ingestion::reader_import::{reader_value, reading_location, reading_progress};
use crate::ingestion::reader_import::{ReaderImportBook, ReaderImportSource};

mod library;
pub use library::ReadestLibrary;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadestBook {
    pub hash: String,
    #[serde(deserialize_with = "readest_format")]
    pub format: BookFormat,
    pub title: String,
    #[serde(default)]
    pub file_path: Option<PathBuf>,
    #[serde(default)]
    pub reading_status: Option<ReadestReadingStatus>,
    #[serde(default)]
    pub group_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReadestReadingStatus {
    Unread,
    Reading,
    Finished,
    Abandoned,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadestConfig {
    pub location: Option<String>,
    pub progress: Option<[f64; 2]>,
    #[serde(default)]
    pub booknotes: Vec<Value>,
    #[serde(default, rename = "_bokheim_annotation_ids")]
    pub annotation_ids: BTreeMap<String, String>,
}

/// The absolute reference takes precedence; a managed book can still be found
/// under Books/<hash> when an exported reference belongs to another device.
pub fn resolve_book_path(books_directory: &Path, book: &ReadestBook) -> Result<PathBuf, LibraryError> {
    if let Some(path) = &book.file_path {
        let path = if path.is_absolute() { path.clone() } else { books_directory.join(path) };
        if path.is_file() {
            return Ok(path);
        }
    }
    let hash = filenames::validate_component(&book.hash)?;
    let directory = books_directory.join(hash);
    let candidates =
        fs::read_dir(directory)?.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_file() && path.file_name().and_then(|s| s.to_str()).and_then(BookFormat::from_file_name) == Some(book.format)).collect::<Vec<_>>();
    match candidates.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(LibraryError::from("Readest book file is not available locally")),
        _ => Err(LibraryError::from("Readest managed folder contains several possible book files")),
    }
}

fn readest_format<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BookFormat, D::Error> {
    match String::deserialize(deserializer)?.as_str() {
        "EPUB" => Ok(BookFormat::Epub),
        "PDF" => Ok(BookFormat::Pdf),
        _ => Err(D::Error::custom("Readest import currently supports EPUB and PDF books")),
    }
}

pub(crate) fn resolve_import(books_directory: &Path, book: ReadestBook, config: ReadestConfig) -> Result<ReaderImportBook<(ReadestBook, ReadestConfig)>, LibraryError> {
    let format = book.format;
    Ok(ReaderImportBook {
        path: resolve_book_path(books_directory, &book)?,
        format,
        folders: library::group_components(book.group_name.as_deref().unwrap_or_default())?,
        skipped_pdf_annotations: if format == BookFormat::Pdf { config.booknotes.len() } else { 0 },
        reader: (book, config),
    })
}

pub(crate) fn prepare_state((book, config): &(ReadestBook, ReadestConfig), _path: &Path, book_id: BookId, format: BookFormat, inspection: &InspectedBook, warnings: &mut Vec<String>) -> ReaderImportState {
    let mut state = ReaderImportState { annotations: epub_annotations(book, config, book_id, format), reading: reading_state(book, config, format), ..Default::default() };
    state.chapter_read = match book.reading_status {
        Some(ReadestReadingStatus::Finished | ReadestReadingStatus::Unread) => {
            let mut value = ChapterReadStatus::default();
            value.mark_all(&inspection.toc, book.reading_status == Some(ReadestReadingStatus::Finished));
            Some(value)
        }
        Some(ReadestReadingStatus::Abandoned) => {
            warnings.push("Readest abandoned status has no Bokheim equivalent; reading progress is retained".into());
            None
        }
        _ => None,
    };
    state
}

fn reading_state(book: &ReadestBook, config: &ReadestConfig, format: BookFormat) -> Option<ReadingPositionState> {
    let location = match config.location.as_deref().filter(|location| !location.is_empty()) {
        None if book.reading_status == Some(ReadestReadingStatus::Finished) => BookLocation::start(format),
        None => return None,
        Some(location) => reader_value(reading_location(location, format, ReaderImportSource::Readest))?,
    };
    let progress = match book.reading_status {
        Some(ReadestReadingStatus::Finished) => ReadProgress::COMPLETE,
        Some(ReadestReadingStatus::Unread) => ReadProgress::ZERO,
        _ => reading_progress(config.progress),
    };
    Some(ReadingPositionState { location, progress })
}

fn epub_annotations(book: &ReadestBook, config: &ReadestConfig, hash: BookId, format: BookFormat) -> Vec<Annotation> {
    // Deliberately never interpret Readest's PDF text-layer CFIs as EPUB anchors.
    if format == BookFormat::Pdf {
        return Vec::new();
    }
    config
        .booknotes
        .iter()
        .filter(|note| note["deletedAt"].is_null())
        .filter_map(|note| {
            reader_value((|| {
                let id = note["id"].as_str().ok_or("Readest annotation has no id")?;
                let exported_id = note.get("_bokheim_id").and_then(Value::as_str).filter(|id| !id.is_empty());
                let id = exported_id.map(str::to_owned).or_else(|| config.annotation_ids.get(id).cloned()).unwrap_or_else(|| annotation_id(ReaderFormat::Readest, &book.hash, hash, id));
                decode_annotation(ReaderFormat::Readest, note, hash, id).map_err(LibraryError::from)
            })())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{EpubCfi, EpubCfiScope};
    use serde_json::json;

    fn book(extra: Value) -> ReadestBook {
        let mut data = json!({"hash":"example", "format":"EPUB", "title":"Main title: Subtitle"});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(data).unwrap()
    }

    #[test]
    fn finished_status_survives_without_a_saved_location() {
        let source = book(json!({"readingStatus":"finished"}));
        let value = reading_state(&source, &ReadestConfig::default(), BookFormat::Epub).unwrap();
        assert_eq!(value.progress.value(), 100.0);
    }

    #[test]
    fn explicit_unread_status_retains_location_and_resets_progress() {
        let source = book(json!({"readingStatus":"unread"}));
        let config = ReadestConfig { location: Some("epubcfi(/6/4)".into()), progress: Some([99.0, 100.0]), ..Default::default() };
        let value = reading_state(&source, &config, BookFormat::Epub).unwrap();
        assert_eq!(value.progress.value(), 0.0);
        assert_eq!(value.location, BookLocation::Epub(EpubCfi::parse_with_scope("epubcfi(/6/4)", EpubCfiScope::Publication).unwrap()));
    }

    #[test]
    fn explicit_status_overrides_progress_without_bypassing_location_validation() {
        for (status, expected) in [("finished", 100.0), ("unread", 0.0)] {
            let source = book(json!({"readingStatus":status}));
            let mut config = ReadestConfig { location: Some("epubcfi(/6/4)".into()), progress: Some([f64::NAN, 0.0]), ..Default::default() };
            let Some(value) = reading_state(&source, &config, BookFormat::Epub) else { panic!("expected reading state") };
            assert_eq!(value.progress.value(), expected);
            config.location = Some("invalid CFI".into());
            assert!(reading_state(&source, &config, BookFormat::Epub).is_none());
        }
    }
    #[test]
    fn installed_annotations_keep_bokheim_ids_on_reader_import() {
        let source = book(json!({"hash":"reader-hash"}));
        let config: ReadestConfig = serde_json::from_value(json!({
            "booknotes":[{"id":"reader-note","type":"annotation","cfi":"epubcfi(/6/2!/4/2/1:0)","text":"Quote","note":"Note","createdAt":1,"updatedAt":2}],
            "_bokheim_annotation_ids":{"reader-note":"bokheim-note"}
        }))
        .unwrap();
        let annotations = epub_annotations(&source, &config, BookId::from_bytes([3; 32]), BookFormat::Epub);
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].id, "bokheim-note");
        let mut rewritten = config;
        rewritten.annotation_ids.clear();
        rewritten.booknotes[0]["_bokheim_id"] = "bokheim-note".into();
        assert_eq!(epub_annotations(&source, &rewritten, BookId::from_bytes([3; 32]), BookFormat::Epub)[0].id, "bokheim-note");
    }
}

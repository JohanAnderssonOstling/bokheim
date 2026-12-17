//! Foliate's URI store and per-publication JSON, including EPUB CFIs.
//! Contract: johnfactotum/foliate, gtk4/src/{library,data,annotations}.js.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::LibraryError;
use book_content::{Book, BookFormat as ContainerFormat};
use book_model::BookTocEntry;
use book_model::{Annotation, BookFormat};
use content_address::BookId;
use library_database::transfer::ReaderImportState;
use library_replica::ReadingPositionState;
use md5::{Digest, Md5};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::ingestion::LibraryResources;
#[cfg(test)]
use crate::ingestion::reader_import::ImportMode;
use crate::ingestion::reader_import::{ImportReport, ReaderBookCounts, ReaderImportBook, ReaderImportOptions, ReaderImportSource, ReaderLibrarySummary, import_books};
use crate::ingestion::reader_import::{reader_value, reading_location, reading_progress};

use reader_interop::{ReaderFormat, annotation_id, decode_annotation, encoded_identifier};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoliateData {
    last_location: Option<String>,
    progress: Option<[f64; 2]>,
    #[serde(default)]
    annotations: Vec<Value>,
    #[serde(default, rename = "_bokheim_annotation_ids")]
    annotation_ids: BTreeMap<String, String>,
    #[serde(default)]
    bookmarks: Vec<String>,
}
pub(crate) struct FoliateBook {
    identifier: String,
    data: FoliateData,
}

pub struct FoliateLibrary {
    counts: ReaderBookCounts,
    books: Vec<(String, Result<ReaderImportBook<FoliateBook>, LibraryError>)>,
}

impl FoliateLibrary {
    /// Native, Flatpak and Snap use distinct default data roots. Import all
    /// installed variants; byte identity prevents duplicate book placements.
    pub fn default_directories() -> Result<Vec<PathBuf>, LibraryError> {
        reader_interop::profiles::foliate_directories().map_err(LibraryError::from)
    }
    pub fn load_default() -> Result<Self, LibraryError> {
        let mut library = Self { counts: ReaderBookCounts::default(), books: Vec::new() };
        let mut found = false;
        for root in Self::default_directories()? {
            if root.join("library/uri-store.json").is_file() {
                found = true;
                let loaded = Self::open(root)?;
                library.counts.epub += loaded.counts.epub;
                library.counts.pdf += loaded.counts.pdf;
                library.books.extend(loaded.books);
            }
        }
        if !found {
            return Err(LibraryError::from("could not find Foliate's library in its default locations"));
        }
        Ok(library)
    }
    pub fn open(directory: impl AsRef<Path>) -> Result<Self, LibraryError> {
        #[derive(Deserialize)]
        struct UriStore {
            uris: Vec<[String; 2]>,
        }
        let directory = directory.as_ref();
        let store: UriStore = serde_json::from_slice(&fs::read(directory.join("library/uri-store.json"))?)?;
        // Foliate constructs a Map: the most recent duplicate identifier wins.
        let uris: BTreeMap<_, _> = store.uris.into_iter().map(|[id, uri]| (id, uri)).collect();
        let mut books = Vec::new();
        let mut counts = ReaderBookCounts::default();
        for (identifier, uri) in uris {
            let path = local_path(&uri);
            let name = path.as_deref().unwrap_or_else(|_| Path::new(&uri));
            let Some(format @ (BookFormat::Epub | BookFormat::Pdf)) = name.file_name().and_then(|name| name.to_str()).and_then(BookFormat::from_file_name) else { continue };
            let json_path = directory.join(format!("{}.json", encoded_identifier(&identifier)));
            if !json_path.is_file() {
                continue;
            } // Removed from Foliate's book list.
            let data = fs::read(json_path).map_err(LibraryError::from).map(|bytes| reader_value(serde_json::from_slice::<FoliateData>(&bytes)).unwrap_or_default());
            let title = name.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            counts.include(format);
            let resolved = path.and_then(|path| {
                let data = data?;
                let skipped_pdf_annotations = if format == BookFormat::Pdf { data.annotations.len() } else { 0 };
                Ok(ReaderImportBook { path, format, folders: vec!["Foliate".to_owned()], reader: FoliateBook { identifier, data }, skipped_pdf_annotations })
            });
            books.push((title, resolved));
        }
        Ok(Self { counts, books })
    }
    pub fn summary(&self) -> ReaderLibrarySummary {
        ReaderLibrarySummary { counts: self.counts, groups: Vec::new() }
    }
    pub async fn import(self, importer: &LibraryResources, options: ReaderImportOptions) -> Result<ImportReport, LibraryError> {
        if options.group.is_some() {
            return Err(LibraryError::from("Foliate does not store library groups"));
        }
        import_books(importer, ReaderImportSource::Foliate, self.books, options, FoliateBook::prepare_state).await
    }
}

fn local_path(uri: &str) -> Result<PathBuf, LibraryError> {
    if let Some(relative) = uri.strip_prefix("~/") {
        return Ok(dirs::home_dir().ok_or("could not locate the home directory")?.join(relative));
    }
    if Path::new(uri).is_absolute() {
        return Ok(uri.into());
    }
    Url::parse(uri)?.to_file_path().map_err(|_| LibraryError::from("Foliate book reference is not a local file URI"))
}

// Foliate uses the EPUB package identifier (or PDF dc:identifier); only books
// without one use MD5 of the first 10,000,000 bytes. Verify the imported
// publication before applying its saved reader state.
fn verify_identity(expected: &str, path: &Path, format: BookFormat) -> Result<Option<Book>, LibraryError> {
    let book = (format == BookFormat::Epub).then(|| File::open(path).and_then(|reader| Book::open_reader(ContainerFormat::Epub, reader))).transpose()?;
    let matches = if let Some(book) = &book {
        match book.publication_identifier() {
            Some(actual) => actual == expected,
            None => fallback_identifier(path)? == expected,
        }
    } else if expected.starts_with("foliate:") {
        fallback_identifier(path)? == expected
    } else {
        // Only dictionaries/XMP are needed to verify Foliate's publication
        // reference; the ordinary inspection supplies the imported metadata.
        book_inspection::inspect_pdf_metadata(path)?.metadata.book.identifiers.iter().any(|identifier| identifier.value() == expected)
    };
    if !matches {
        return Err(LibraryError::from("Foliate's saved reference points to a different publication"));
    }
    Ok(book)
}
fn fallback_identifier(path: &Path) -> Result<String, LibraryError> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?.take(10_000_000));
    let mut digest = Md5::new();
    io::copy(&mut reader, &mut digest)?;
    Ok(format!("foliate:{:x}", digest.finalize()))
}

impl FoliateBook {
    pub(crate) fn prepare_state(&self, path: &Path, book_id: BookId, format: BookFormat, navigation: &[BookTocEntry], warnings: &mut Vec<String>) -> ReaderImportState {
        let Some(book) = reader_value(verify_identity(&self.identifier, path, format)) else { return ReaderImportState::default() };
        let data = &self.data;
        let mut state = ReaderImportState { reading: reading_state(data, format), annotations: annotations(data, &self.identifier, book_id, format), foliate_annotations: true, ..Default::default() };
        if let Some(mut book) = book.filter(|_| !state.annotations.is_empty() && !navigation.is_empty()) {
            let index = {
                let cfis = state.annotations.iter().filter_map(|annotation| annotation.anchor.epub_cfi_value()).collect::<Vec<_>>();
                book.toc_for_cfis(navigation, &cfis)
            };
            match index {
                Ok(toc) => {
                    for annotation in &mut state.annotations {
                        annotation.toc_ordinal = annotation.anchor.epub_cfi_value().and_then(|cfi| toc.ordinal_for_cfi(cfi));
                    }
                }
                Err(error) => warnings.push(format!("Annotations imported without TOC sections: {error}")),
            }
        }
        if !data.bookmarks.is_empty() {
            warnings.push(format!("{} bookmarks remain in Foliate; bookmark import is not supported", data.bookmarks.len()));
        }
        state
    }
}

fn reading_state(data: &FoliateData, format: BookFormat) -> Option<ReadingPositionState> {
    let Some(cfi) = data.last_location.as_deref().filter(|location| !location.is_empty()) else { return None };
    let location = reader_value(reading_location(cfi, format, ReaderImportSource::Foliate))?;
    let progress = reading_progress(data.progress);
    Some(ReadingPositionState { location, progress })
}

fn annotations(data: &FoliateData, identifier: &str, hash: content_address::BookId, format: BookFormat) -> Vec<Annotation> {
    if format != BookFormat::Epub {
        return Vec::new();
    }
    data.annotations
        .iter()
        .filter_map(|source| {
            reader_value((|| {
                let cfi = source["value"].as_str().ok_or("Foliate annotation has no CFI")?;
                let id = source
                    .get("_bokheim_id")
                    .or_else(|| source.pointer("/_bokheim/model/id"))
                    .map(|value| value.as_str().ok_or("invalid Foliate annotation identity"))
                    .transpose()?
                    .or_else(|| data.annotation_ids.get(cfi).map(String::as_str))
                    .map(str::to_owned)
                    .unwrap_or_else(|| annotation_id(ReaderFormat::Foliate, identifier, hash, cfi));
                decode_annotation(ReaderFormat::Foliate, source, hash, id).map_err(LibraryError::from)
            })())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingestion::reader_import::test_importer;
    use crate::library::import::operation::ImportOperation;
    use book_model::{AnnotationAnchor, AnnotationStyle, BookLocation, EpubCfi, EpubCfiScope};
    use library_model::ROOT_DIR_ID;
    use serde_json::json;

    const FIRST: &[u8] = include_bytes!("../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub");
    const SECOND: &[u8] = include_bytes!("../../tests/fixtures/cloud-cover.epub");

    #[test]
    fn fallback_identifier_hashes_only_foliates_ten_million_byte_prefix() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("book.pdf");
        let prefix = vec![b'x'; 10_000_000];
        let mut file = File::create(&path).unwrap();
        file.write_all(&prefix).unwrap();
        file.write_all(b"bytes outside Foliate's identifier prefix").unwrap();
        drop(file);
        assert_eq!(fallback_identifier(&path).unwrap(), format!("foliate:{:x}", Md5::digest(&prefix)));
    }

    fn options(mode: ImportMode) -> ReaderImportOptions {
        ReaderImportOptions { parent_id: ROOT_DIR_ID, group: None, mode }
    }
    fn epub_with_identifier(bytes: &[u8], identifier: &str) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
        let mut source = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut output = ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..source.len() {
            let mut entry = source.by_index(index).unwrap();
            let name = entry.name().to_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            if name.ends_with(".opf") {
                let mut xml = String::from_utf8(bytes).unwrap().replace("unique-identifier=\"id\"", "unique-identifier=\"foliate-fixture\"");
                if !xml.contains("unique-identifier=") {
                    xml = xml.replace("<package ", "<package unique-identifier=\"foliate-fixture\" ");
                }
                xml = xml.replace("</metadata>", &format!("<dc:identifier id=\"foliate-fixture\">{identifier}</dc:identifier></metadata>"));
                bytes = xml.into_bytes();
            }
            output.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
            output.write_all(&bytes).unwrap();
        }
        output.finish().unwrap().into_inner()
    }
    fn fixture(root: &Path, entries: &[(&str, &str, &[u8])]) {
        fs::create_dir(root.join("library")).unwrap();
        let mut uris = Vec::new();
        for (identifier, filename, bytes) in entries {
            let path = root.join(filename);
            fs::write(&path, epub_with_identifier(bytes, identifier)).unwrap();
            uris.push([identifier.to_string(), Url::from_file_path(&path).unwrap().to_string()]);
            fs::write(
                root.join(format!("{}.json", encoded_identifier(identifier))),
                serde_json::to_vec(&json!({
                    "metadata":{"identifier":identifier,"title":format!("Title {identifier}"),"author":[{"name":"Author"}]},
                    "lastLocation":"epubcfi(/6/4!/4/2)", "progress":[2,10],
                    "annotations":[{"value":"epubcfi(/6/4!/4/2,/1:0,/1:1)","text":"A","color":"lime","note":"Hello\n",
                        "created":"2024-05-01T14:14:59.202Z","modified":"2024-05-01T14:15:01.202Z"}],
                    "bookmarks":["epubcfi(/6/4!/4/2)"]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        fs::write(root.join("library/uri-store.json"), serde_json::to_vec(&json!({"uris":uris})).unwrap()).unwrap();
    }
    #[test]
    fn exported_root_ids_preserve_annotation_identity_without_extra_properties() {
        let hash = content_address::BookId::from_bytes([7; 32]);
        let cfi = "epubcfi(/6/2!/4/2,/1:0,/1:7)";
        let data: FoliateData = serde_json::from_value(json!({
            "annotations": [{"value":cfi,"text":"Quote","note":"Note","color":"yellow","created":"","modified":""}],
            "_bokheim_annotation_ids": {cfi: "original-bokheim-id"}
        }))
        .unwrap();
        let imported = annotations(&data, "publication-id", hash, BookFormat::Epub);
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].id, "original-bokheim-id");
        assert_eq!(imported[0].exact_text, "Quote");
    }

    #[test]
    fn uri_decoding_and_identifier_encoding_match_foliate_without_path_escape() {
        assert_eq!(local_path("file:///tmp/B%C3%B6cker/A%20book.epub").unwrap(), PathBuf::from("/tmp/Böcker/A book.epub"));
        assert_eq!(local_path("~/Books/A.epub").unwrap(), dirs::home_dir().unwrap().join("Books/A.epub"));
        assert!(local_path("https://example.org/book.epub").is_err());
        assert!(local_path("file://remote-host/book.epub").is_err());
        assert_eq!(encoded_identifier("urn:isbn:978-1"), "urn%3Aisbn%3A978-1");
        assert_eq!(encoded_identifier("../outside/ö"), "..%2Foutside%2F%C3%B6");
    }
    #[tokio::test]
    async fn copy_preserves_native_cfis_notes_styles_timestamps_and_reuses_destination() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fixture(root.path(), &[("urn:isbn:1", "A book ö.epub", FIRST)]);
        let original = fs::read(root.path().join("urn%3Aisbn%3A1.json")).unwrap();
        let mut importer = test_importer(destination.path()).await;

        let owned_name = "Target".to_owned();
        let parent = importer.database.run(move |database| database.create_directory(&ROOT_DIR_ID, &owned_name)).await.unwrap().id;
        let options = ReaderImportOptions { parent_id: parent, ..options(ImportMode::Copy) };
        let source = FoliateLibrary::open(root.path()).unwrap();
        assert_eq!(source.summary().counts.total(), 1);
        assert!(source.summary().groups.is_empty());
        let report = ImportOperation::new(String::new()).1.run(source.import(&importer, options.clone())).await;
        assert_eq!((report.imported, report.failures.len()), (1, 0));
        assert_eq!(report.warnings.len(), 1); // Explicitly reports unsupported bookmarks.
        assert!(destination.path().join("Target/Foliate/A book ö.epub").is_file());
        assert!(!destination.path().join("Foliate").exists());
        let owned_checksum = blake3::hash(&epub_with_identifier(FIRST, "urn:isbn:1")).into();
        let hash = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        assert_eq!(importer.database.run(move |database| database.reading_position(&hash)).await.unwrap(), Some(BookLocation::Epub(EpubCfi::parse_with_scope("epubcfi(/6/4!/4/2)", EpubCfiScope::Publication).unwrap())));
        let notes = importer.database.run(move |database| database.annotations(hash)).await.unwrap();
        assert_eq!(notes.len(), 1);
        let note = &notes[0];
        assert_eq!(note.note, "Hello\n");
        assert_eq!(note.color, 0x00ff00);
        assert_eq!(note.created_at, 1714572899202);
        assert_eq!(note.modified_at, 1714572901202);
        assert!(note.anchor.is_epub_publication_cfi());
        let repeated = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options)).await;
        assert_eq!((repeated.imported, repeated.already_present), (0, 1));
        assert_eq!(importer.database.run(move |database| database.annotations(hash)).await.unwrap(), notes);
        assert_eq!(fs::read(root.path().join("urn%3Aisbn%3A1.json")).unwrap(), original);
        assert_eq!(fs::read(root.path().join("A book ö.epub")).unwrap(), epub_with_identifier(FIRST, "urn:isbn:1"));
    }
    #[tokio::test]
    async fn moved_highlights_reuse_identity_in_copy_and_move_imports_without_restoring_deletions() {
        for mode in [ImportMode::Copy, ImportMode::Move] {
            let root = tempfile::tempdir().unwrap();
            let destination = tempfile::tempdir().unwrap();
            fixture(root.path(), &[("moving", "book.epub", FIRST)]);
            let mut importer = test_importer(destination.path()).await;

            let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
            assert!(report.failures.is_empty(), "{report:?}");
            let owned_checksum = blake3::hash(&epub_with_identifier(FIRST, "moving")).into();
            let book = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
            let mut original = importer.database.run(move |database| database.annotations(book)).await.unwrap().pop().unwrap();
            original.note = "Edited locally".into();
            original.style = AnnotationStyle::Underline;
            original.recurrence = Some(book_model::AnnotationRecurrence::new(book_model::RecurringScope::Book));
            original.modified_at += 1;
            let owned_value = original.clone();
            importer.database.run(move |database| database.upsert_annotation(&owned_value)).await.unwrap();
            let path = root.path().join("moving.json");
            let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            data["annotations"][0]["value"] = json!("epubcfi(/6/4!/4/4,/1:0,/1:1)");
            data["annotations"][0]["text"] = json!("B");
            data["annotations"][0]["modified"] = json!("2024-05-02T14:15:01.202Z");
            if matches!(mode, ImportMode::Move) {
                // A retained ID is stronger evidence than an absent date.
                data["annotations"][0]["_bokheim"] = json!({"model":{"id":original.id}});
                data["annotations"][0]["created"] = json!("");
            }
            fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
            let watermark = importer.database.run(move |database| database.sync_outbox_watermark()).await.unwrap();
            let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(mode))).await;
            assert!(report.failures.is_empty(), "{report:?}");
            let notes = importer.database.run(move |database| database.annotations(book)).await.unwrap();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].id, original.id);
            assert_eq!(notes[0].note, original.note);
            assert_eq!(notes[0].style, original.style);
            assert_eq!(notes[0].created_at, original.created_at);
            assert_eq!(notes[0].recurring_scope(), original.recurring_scope());
            assert_eq!(notes[0].anchor.epub_cfi_value(), data["annotations"][0]["value"].as_str());
            assert_eq!(notes[0].exact_text, "B");
            assert!(importer.database.run(move |database| database.sync_outbox_watermark()).await.unwrap() > watermark);
            // Move consumes the source. Recreate it to test a subsequent import.
            fs::write(root.path().join("book.epub"), epub_with_identifier(FIRST, "moving")).unwrap();
            let owned_id = original.id.to_owned();
            importer.database.run(move |database| database.delete_annotation(&owned_id, 1_800_000_000_000)).await.unwrap();
            data["annotations"][0]["value"] = json!("epubcfi(/6/4!/4/6,/1:0,/1:1)");
            data["annotations"][0]["modified"] = json!("2027-05-02T14:15:01.202Z");
            fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
            let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(mode))).await;
            assert!(report.failures.is_empty(), "{report:?}");
            assert!(importer.database.run(move |database| database.annotations(book)).await.unwrap().is_empty());
            assert_eq!(importer.database.run(move |database| database.annotation_history(book)).await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn ambiguous_moved_highlights_are_skipped_without_blocking_a_move() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fixture(root.path(), &[("ambiguous", "book.epub", FIRST)]);
        let mut importer = test_importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
        assert!(report.failures.is_empty());
        let owned_checksum = blake3::hash(&epub_with_identifier(FIRST, "ambiguous")).into();
        let book = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        let mut second = importer.database.run(move |database| database.annotations(book)).await.unwrap().pop().unwrap();
        second.id = "same-creation-time".into();
        second.anchor = AnnotationAnchor::epub_publication_cfi("epubcfi(/6/4!/4/4,/1:0,/1:1)");
        let owned_value = second.clone();
        importer.database.run(move |database| database.upsert_annotation(&owned_value)).await.unwrap();
        let notes = importer.database.run(move |database| database.annotations(book)).await.unwrap();
        let watermark = importer.database.run(move |database| database.sync_outbox_watermark()).await.unwrap();
        let path = root.path().join("ambiguous.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        data["annotations"][0]["value"] = json!("epubcfi(/6/4!/4/6,/1:0,/1:1)");
        let bytes = serde_json::to_vec(&data).unwrap();
        fs::write(&path, &bytes).unwrap();
        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Move))).await;
        assert!(report.failures.is_empty(), "{report:?}");
        assert_eq!(report.already_present, 1);
        assert!(!root.path().join("book.epub").exists());
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(importer.database.run(move |database| database.annotations(book)).await.unwrap(), notes);
        assert_eq!(importer.database.run(move |database| database.sync_outbox_watermark()).await.unwrap(), watermark);
    }

    #[tokio::test]
    async fn imported_cfis_match_nested_toc_sections_and_export_under_their_headings() {
        use library_annotation_export::export;
        use library_model::{AnnotationExportFormat, AnnotationExportOptions, AnnotationExportOutcome};
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let epub = include_bytes!("../../../book-content/tests/fixtures/annotation-toc.epub");
        fixture(root.path(), &[("toc-book", "book.epub", epub)]);
        let data_path = root.path().join("toc-book.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&data_path).unwrap()).unwrap();
        data["annotations"] = json!([
            {"value":"epubcfi(/8[sp!ine]/4[one^]id]!/4/4,/1:0,/1:6)","text":"Before quote","note":"First note"},
            {"value":"epubcfi(/8/4!/4/6/4,/1:0,/1:5)","text":"After quote","note":"Section note"},
            {"value":"epubcfi(/8/8!/4/2,/1:0,/1:4)","text":"Next quote","note":"Next note"},
            {"value":"epubcfi(/8/6!/4/2,/1:0,/1:4)","text":"Unresolved quote","note":"Keep unresolved"}
        ]);
        fs::write(&data_path, serde_json::to_vec(&data).unwrap()).unwrap();
        let mut importer = test_importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
        assert_eq!((report.imported, report.failures.len()), (1, 0), "{report:?}");
        let owned_checksum = blake3::hash(&epub_with_identifier(epub, "toc-book")).into();
        let book = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        let notes = importer.database.run(move |database| database.annotations(book)).await.unwrap();
        for (text, ordinal) in [("Before quote", Some(0)), ("After quote", Some(1)), ("Next quote", Some(2)), ("Unresolved quote", None)] {
            assert_eq!(notes.iter().find(|note| note.exact_text == text).unwrap().toc_ordinal, ordinal, "{text}");
        }
        let export_options = AnnotationExportOptions { destination: output.path().to_owned(), formats: vec![AnnotationExportFormat::Markdown, AnnotationExportFormat::Foliate], install_readers: false };
        let report = export(&importer.database, &importer.storage, ROOT_DIR_ID, export_options.clone()).await.unwrap();
        assert_eq!(report.results.len(), 2);
        assert!(report.results.iter().all(|result| matches!(result.outcome, AnnotationExportOutcome::Written)), "{report:?}");
        let markdown_path = &report.results.iter().find(|result| result.destination.format == AnnotationExportFormat::Markdown).unwrap().destination.path;
        let markdown = fs::read_to_string(markdown_path).unwrap();
        for (heading, quote) in [("### Chapter One", "Before quote"), ("#### Second section", "After quote"), ("### Chapter Two", "Next quote"), ("## Other annotations", "Unresolved quote")] {
            let heading = markdown.find(&format!("{heading}\n")).unwrap();
            assert!(heading < markdown.find(quote).unwrap(), "{markdown}");
        }
        assert!(markdown.contains("## Part\n"), "unresolved grouping headings remain in the export");

        // Export preserves external Foliate notes without importing them into the library.
        let foliate_path = &report.results.iter().find(|result| result.destination.format == AnnotationExportFormat::Foliate).unwrap().destination.path;
        let mut external: Value = serde_json::from_slice(&fs::read(foliate_path).unwrap()).unwrap();
        external["annotations"].as_array_mut().unwrap().push(json!({"value":"epubcfi(/8/4!/4/6/2,/1:0,/1:6)","text":"New external quote","note":"New external note","color":"yellow"}));
        fs::write(foliate_path, serde_json::to_vec(&external).unwrap()).unwrap();
        let refreshed = export(&importer.database, &importer.storage, ROOT_DIR_ID, export_options).await.unwrap();
        assert!(refreshed.results.iter().all(|result| matches!(result.outcome, AnnotationExportOutcome::Written)), "{refreshed:?}");
        assert!(importer.database.run(move |database| database.annotations(book)).await.unwrap().iter().all(|note| note.exact_text != "New external quote"));
        assert!(fs::read_to_string(foliate_path).unwrap().contains("New external quote"));
        assert!(!fs::read_to_string(markdown_path).unwrap().contains("New external quote"));

        // Re-import fills missing chapter metadata without replacing local edits.
        let mut older = notes.iter().find(|note| note.exact_text == "Before quote").unwrap().clone();
        older.toc_ordinal = None;
        older.note = "Edited in Bokheim".into();
        older.modified_at = 10;
        let owned_value = older.clone();
        importer.database.run(move |database| database.upsert_annotation(&owned_value)).await.unwrap();
        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
        assert!(report.failures.is_empty(), "{report:?}");
        let current = importer.database.run(move |database| database.annotations(book)).await.unwrap().into_iter().find(|note| note.id == older.id).unwrap();
        assert_eq!(current.toc_ordinal, Some(0));
        assert_eq!(current.note, older.note);
        assert_eq!(current.modified_at, older.modified_at);
        let owned_id = older.id.to_owned();
        importer.database.run(move |database| database.delete_annotation(&owned_id, 11)).await.unwrap();
        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
        assert!(report.failures.is_empty(), "{report:?}");
        assert!(!importer.database.run(move |database| database.annotations(book)).await.unwrap().iter().any(|note| note.id == older.id));
    }

    #[tokio::test]
    async fn invalid_annotation_is_skipped_without_blocking_valid_notes_or_moves() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fixture(root.path(), &[("a", "a.epub", FIRST), ("b", "b.epub", SECOND)]);
        let path = root.path().join("a.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let valid = data["annotations"][0].clone();
        data["annotations"].as_array_mut().unwrap().push(valid);
        data["annotations"][0]["value"] = json!("invalid CFI");
        fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
        let mut importer = test_importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Move))).await;
        assert_eq!((report.imported, report.failures.len()), (2, 0));
        assert!(!root.path().join("a.epub").exists());
        let checksum = blake3::hash(&epub_with_identifier(FIRST, "a")).into();
        let book = importer.database.run(move |database| database.book_for_local_content(checksum)).await.unwrap().unwrap();
        assert_eq!(importer.database.run(move |database| database.annotations(book)).await.unwrap().len(), 1);
        assert!(!root.path().join("b.epub").exists());
        assert_eq!(fs::read(destination.path().join("Foliate/b.epub")).unwrap(), epub_with_identifier(SECOND, "b"));
    }
    #[tokio::test]
    async fn missing_and_remote_sources_fail_individually_and_keep_other_books_importable() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fixture(root.path(), &[("a", "a.epub", FIRST), ("b", "b.epub", FIRST), ("c", "c.epub", SECOND)]);
        fs::remove_file(root.path().join("a.epub")).unwrap();
        let store = root.path().join("library/uri-store.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        data["uris"][1][1] = json!("https://example.org/b.epub");
        fs::write(store, serde_json::to_vec(&data).unwrap()).unwrap();
        let mut importer = test_importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Move))).await;
        assert_eq!((report.imported, report.failures.len()), (1, 2));
        assert_eq!(fs::read(root.path().join("b.epub")).unwrap(), epub_with_identifier(FIRST, "b"));
    }
    #[tokio::test]
    async fn stale_reference_imports_the_file_without_applying_unrelated_reader_state() {
        for mode in [ImportMode::Copy, ImportMode::Move] {
            let root = tempfile::tempdir().unwrap();
            let destination = tempfile::tempdir().unwrap();
            fixture(root.path(), &[("expected", "book.epub", FIRST)]);
            // The same saved pathname now contains another, valid publication.
            fs::write(root.path().join("book.epub"), SECOND).unwrap();
            let mut importer = test_importer(destination.path()).await;

            let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(mode))).await;
            assert_eq!((report.imported, report.failures.len()), (1, 0));
            assert_eq!(root.path().join("book.epub").exists(), mode == ImportMode::Copy);
            assert_eq!(fs::read(destination.path().join("Foliate/book.epub")).unwrap(), SECOND);
            let checksum = blake3::hash(SECOND).into();
            let book = importer.database.run(move |database| database.book_for_local_content(checksum)).await.unwrap().unwrap();
            assert!(importer.database.run(move |database| database.reading_position(&book)).await.unwrap().is_none());
            assert!(importer.database.run(move |database| database.annotations(book)).await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn generated_identifier_and_sparse_metadata_preserve_the_embedded_author() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("library")).unwrap();
        let path = root.path().join("book.epub");
        fs::write(&path, FIRST).unwrap();
        let identifier = fallback_identifier(&path).unwrap();
        fs::write(root.path().join("library/uri-store.json"), serde_json::to_vec(&json!({"uris":[[identifier,Url::from_file_path(&path).unwrap().to_string()]]})).unwrap()).unwrap();
        fs::write(root.path().join(format!("{}.json", encoded_identifier(&identifier))), serde_json::to_vec(&json!({"metadata":{"title":"Sparse metadata"}})).unwrap()).unwrap();
        let mut importer = test_importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(ImportMode::Copy))).await;
        assert_eq!((report.imported, report.failures.len()), (1, 0));
        let owned_checksum = content_address::ContentHash::from(*blake3::hash(FIRST).as_bytes());
        let hash = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        let record = importer.database.run(move |database| database.local_book_metadata(hash).map(|metadata| metadata.state)).await.unwrap().addition.record;
        assert_eq!(record.authors().map(|author| author.name()).collect::<Vec<_>>(), vec!["Ada Author"]);
    }

    #[test]
    fn generated_identifiers_hash_exactly_the_first_ten_million_bytes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("book.pdf");
        let mut bytes = vec![b'a'; 10_000_000];
        bytes.extend_from_slice(b"tail");
        fs::write(&path, &bytes).unwrap();
        let expected = format!("foliate:{:x}", Md5::digest(&bytes[..10_000_000]));
        assert_eq!(fallback_identifier(&path).unwrap(), expected);
        bytes[10_000_000] = b'b';
        fs::write(&path, &bytes).unwrap();
        assert_eq!(fallback_identifier(&path).unwrap(), expected);
    }

    #[tokio::test]
    async fn pdf_library_imports_verify_declared_or_generated_identity_without_page_inspection() {
        use std::io::Write;
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier>external-pdf-id</dc:identifier></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for object in [
            "<< /Type /Catalog /Pages 3 0 R /Metadata 2 0 R >>".to_owned(),
            format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xml}\nendstream", xml.len()),
            "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 3 0 R /MediaBox [0 0 600 800] >>".to_owned(),
        ] {
            offsets.push(pdf.len());
            write!(pdf, "{} 0 obj\n{object}\nendobj\n", offsets.len()).unwrap();
        }
        let xref = pdf.len();
        pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").unwrap();
        }
        write!(pdf, "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").unwrap();
        for mode in [ImportMode::Copy, ImportMode::Move] {
            for declared in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let destination = tempfile::tempdir().unwrap();
                fs::create_dir(root.path().join("library")).unwrap();
                let path = root.path().join("book.pdf");
                fs::write(&path, &pdf).unwrap();
                let identifier = if declared { "external-pdf-id".to_owned() } else { fallback_identifier(&path).unwrap() };
                fs::write(root.path().join("library/uri-store.json"), serde_json::to_vec(&json!({"uris":[[identifier,Url::from_file_path(&path).unwrap().to_string()]]})).unwrap()).unwrap();
                fs::write(
                    root.path().join(format!("{}.json", encoded_identifier(&identifier))),
                    serde_json::to_vec(&json!({"metadata":{"title":"Foliate PDF","author":"External author"},"lastLocation":"epubcfi(/6/2)","annotations":[{"ignored":"PDF annotation"}]})).unwrap(),
                )
                .unwrap();
                let mut importer = test_importer(destination.path()).await;

                let report = ImportOperation::new(String::new()).1.run(FoliateLibrary::open(root.path()).unwrap().import(&importer, options(mode))).await;
                assert!(report.failures.is_empty(), "{report:?}");
                assert_eq!(report.imported, 1);
                assert_eq!(path.exists(), mode == ImportMode::Copy);
                let owned_checksum = blake3::hash(&pdf).into();
                let hash = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
                let state = importer.database.run(move |database| database.local_book_metadata(hash).map(|metadata| metadata.state)).await.unwrap();
                assert_ne!(state.addition.record.title, "Foliate PDF");
                assert!(state.addition.pdf.is_none(), "page dimensions belong to the reader session");
                assert!(state.addition.navigation.is_some());
                assert!(state.annotations.is_empty());
                assert_eq!(importer.database.run(move |database| database.reading_position(&hash)).await.unwrap(), Some(BookLocation::Page(0)));
            }
        }
    }

    #[test]
    fn pdf_positions_convert_to_pages_and_pdf_notes_are_never_interpreted() {
        let data: FoliateData = serde_json::from_value(json!({
            "lastLocation":"epubcfi(/6/56!/4/2)", "progress":[28,444],
            "annotations":[{"unrecognized":"PDF text layer annotation"}]
        }))
        .unwrap();
        let hash = BookId::from_bytes(*blake3::hash(FIRST).as_bytes());
        let value = reading_state(&data, BookFormat::Pdf).unwrap();
        assert_eq!(value.location, BookLocation::Page(27));
        assert!((value.progress.value() - 100.0 * 28.0 / 444.0).abs() < 0.001);
        assert!(annotations(&data, "pdf", hash, BookFormat::Pdf).is_empty());
        assert!(annotations(&data, "epub", hash, BookFormat::Epub).is_empty());
    }

    #[test]
    fn annotation_styles_colors_and_old_missing_dates_are_preserved() {
        for (value, expected) in [("yellow", 0xffff00), ("orange", 0xffa500), ("#1a2", 0x11aa22), ("#123abc", 0x123abc), ("rgb(1, 2, 3)", 0x010203), ("rgba(1,2,3,1)", 0x010203)] {
            assert_eq!(book_model::parse_annotation_color(value).unwrap(), Some(expected));
        }
        assert_eq!(book_model::parse_annotation_color("#1234567").unwrap(), None);
        assert!(book_model::parse_annotation_color("rgb(999,0,0)").is_err());
        let hash = BookId::from_bytes(*blake3::hash(FIRST).as_bytes());
        for (color, style) in [("underline", AnnotationStyle::Underline), ("squiggly", AnnotationStyle::Squiggly), ("strikethrough", AnnotationStyle::Strikethrough)] {
            let note = json!({"value":"epubcfi(/6/4)","color":color,"note":"Old note"});
            let converted = decode_annotation(ReaderFormat::Foliate, &note, hash, annotation_id(ReaderFormat::Foliate, "id", hash, "epubcfi(/6/4)")).unwrap();
            assert_eq!(converted.style, style);
            assert_eq!(converted.created_at, 0);
            assert_eq!(converted.modified_at, 0);
            assert_eq!(converted.id, decode_annotation(ReaderFormat::Foliate, &note, hash, annotation_id(ReaderFormat::Foliate, "id", hash, "epubcfi(/6/4)")).unwrap().id);
        }
    }
}

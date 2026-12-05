//! Shared contracts and entry points for importing libraries from other readers.
use crate::ingestion::foliate::FoliateLibrary;
use crate::ingestion::import::validate_import_destination;
use crate::ingestion::readest::ReadestLibrary;
use crate::ingestion::{BookImportResult, ImportFailure, LibraryResources};
pub use crate::ImportReport;
use crate::LibraryError;
use book_inspection::InspectedBook;
use book_model::{BookFormat, BookLocation, EpubCfi, EpubCfiScope, ReadProgress};
use client_platform_runtime::executor::run_blocking;
use content_address::BookId;
use library_database::transfer::ReaderImportState;
use library_model::DirId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum ImportMode {
    #[default]
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ReaderImportSource {
    Readest,
    Foliate,
}
impl ReaderImportSource {
    pub fn name(self) -> &'static str {
        match self {
            Self::Readest => "Readest",
            Self::Foliate => "Foliate",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReaderBookCounts {
    pub epub: usize,
    pub pdf: usize,
}

impl ReaderBookCounts {
    pub(crate) fn include(&mut self, format: BookFormat) {
        match format {
            BookFormat::Epub => self.epub += 1,
            BookFormat::Pdf => self.pdf += 1,
            _ => {}
        }
    }

    pub fn total(self) -> usize {
        self.epub + self.pdf
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReaderGroup {
    pub name: String,
    /// Includes all descendant groups, with slash boundaries respected.
    pub counts: ReaderBookCounts,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReaderLibrarySummary {
    pub counts: ReaderBookCounts,
    pub groups: Vec<ReaderGroup>,
}

impl ReaderLibrarySummary {
    pub fn counts_for(&self, group: Option<&str>) -> ReaderBookCounts {
        match group {
            None => self.counts,
            Some(name) => self.groups.iter().find(|group| group.name == name).map(|group| group.counts).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReaderImportOptions {
    pub parent_id: DirId,
    /// None means all groups; an empty string means ungrouped books.
    pub group: Option<String>,
    pub mode: ImportMode,
}

/// Inspect a reader installation without opening a destination library.
pub async fn reader_import_summary(source: ReaderImportSource) -> Result<ReaderLibrarySummary, LibraryError> {
    run_blocking(move || match source {
        ReaderImportSource::Readest => ReadestLibrary::load_default_sync().map(|library| library.summary()),
        ReaderImportSource::Foliate => FoliateLibrary::load_default().map(|library| library.summary()),
    })
    .await?
}

pub(crate) async fn import_reader(importer: &LibraryResources, source: ReaderImportSource, options: ReaderImportOptions) -> Result<ImportReport, LibraryError> {
    match source {
        ReaderImportSource::Readest => run_blocking(ReadestLibrary::load_default_sync).await??.import(importer, options).await,
        ReaderImportSource::Foliate => run_blocking(FoliateLibrary::load_default).await??.import(importer, options).await,
    }
}

/// Source adapters resolve their own paths, formats and saved state.
pub(crate) struct ReaderImportBook<T> {
    pub path: PathBuf,
    pub format: BookFormat,
    pub folders: Vec<String>,
    pub reader: T,
    pub skipped_pdf_annotations: usize,
}

impl<T: Send + 'static> ReaderImportBook<T> {
    pub(crate) async fn import(
        self, importer: &LibraryResources, parent: DirId, mode: ImportMode, convert: fn(&T, &Path, BookId, BookFormat, &InspectedBook, &mut Vec<String>) -> ReaderImportState,
    ) -> Result<BookImportResult, LibraryError> {
        let name = self.path.file_name().and_then(|name| name.to_str()).ok_or("invalid reader source filename")?.to_owned();
        if BookFormat::from_file_name(&name) != Some(self.format) {
            return Err(LibraryError::from("reader format does not match the source filename"));
        }
        let mut imported = match mode {
            ImportMode::Copy => importer.import_stored_book(parent, name, self.path).await?,
            ImportMode::Move => {
                if std::fs::symlink_metadata(&self.path)?.file_type().is_symlink() {
                    return Err(LibraryError::from("copy a reader source symlink instead of moving it"));
                }
                if self.path.canonicalize()?.starts_with(importer.storage.native_library_root().canonicalize()?) {
                    return Err(LibraryError::from("reader source is already inside the destination library"));
                }
                importer.move_book_from_path(parent, &self.path).await?
            }
        };
        let book_id = imported.book_id;
        let result = async {
            let format = self.format;
            let (path, inspection) = importer
                .database
                .run(move |database| {
                    let name = database.transfer_destination_name(&book_id, &parent)?.ok_or("imported placement is missing")?;
                    let path = database.native_book_path(parent, &name)?.ok_or("imported folder is missing")?;
                    let inspection = database.cached_import_inspection(book_id, format, book_inspection::inspection_version(format))?.ok_or("imported inspection is missing")?;
                    Ok((path, inspection))
                })
                .await?;
            let path = importer.storage.native_library_root().join(path.as_str().trim_start_matches('/'));
            let (state, warnings) = run_blocking(move || {
                let mut warnings = Vec::new();
                let state = convert(&self.reader, &path, book_id, format, &inspection, &mut warnings);
                (state, warnings)
            })
            .await?;
            importer.database.run(move |database| database.apply_reader_state(book_id, state)).await?;
            importer.events.contents_changed();
            importer.request_sync(false, [book_id]);
            Ok::<_, LibraryError>(warnings)
        }
        .await;
        match result {
            Ok(warnings) => imported.warnings.extend(warnings),
            Err(error) => imported.warnings.push(format!("Book imported; reader state could not be applied: {error}")),
        }
        Ok(imported)
    }
}

pub(crate) async fn import_books<T: Send + 'static>(
    importer: &LibraryResources, source: ReaderImportSource, books: Vec<(String, Result<ReaderImportBook<T>, LibraryError>)>, options: ReaderImportOptions,
    convert: fn(&T, &Path, BookId, BookFormat, &InspectedBook, &mut Vec<String>) -> ReaderImportState,
) -> Result<ImportReport, LibraryError> {
    let mut report = ImportReport::default();
    if books.is_empty() {
        return Err(LibraryError::from(format!("no EPUB or PDF books were found in the selected {} library", source.name())));
    }
    validate_import_destination(&importer.database, &options.parent_id).await?;
    let mut seen = HashSet::new();
    let paths = books.iter().filter_map(|(_, book)| book.as_ref().ok()).map(|book| book.folders.clone()).filter(|path| seen.insert(path.clone())).collect::<Vec<_>>();
    let destinations = crate::placement::prepare_import_directories(&importer.storage, &importer.database, options.parent_id, &paths).await?;
    for (title, book) in books {
        let result = async {
            let book = book?;
            let parent = if book.folders.is_empty() { options.parent_id } else { destinations.get(&book.folders).copied().ok_or_else(|| LibraryError::from("reader import folder was not prepared"))? };
            let skipped = book.skipped_pdf_annotations;
            let imported = book.import(importer, parent, options.mode, convert).await?;
            report.skipped_pdf_annotations += skipped;
            Ok::<_, LibraryError>(imported)
        }
        .await;
        match result {
            Ok(imported) => {
                if imported.created {
                    report.imported += 1;
                } else {
                    report.already_present += 1;
                }
                report.warnings.extend(imported.warnings.into_iter().map(|warning| format!("{title}: {warning}")));
            }
            Err(error) => report.failures.push(ImportFailure::file(&[title], &error)),
        }
    }
    Ok(report)
}

/// Foliate validates complete CFIs; Readest PDF locations may contain reader
/// text-layer suffixes, so retain its page-prefix admission rule.
pub(crate) fn reading_location(location: &str, format: BookFormat, source: ReaderImportSource) -> Result<BookLocation, LibraryError> {
    if format != BookFormat::Pdf {
        return EpubCfi::parse_with_scope(location, EpubCfiScope::Publication).map(BookLocation::Epub).map_err(LibraryError::from);
    }
    if source == ReaderImportSource::Foliate {
        EpubCfi::parse(location)?;
    }
    let prefix = match source {
        ReaderImportSource::Readest => location.split('!').next().unwrap_or(location).trim_end_matches(')'),
        ReaderImportSource::Foliate => location,
    };
    let invalid = || LibraryError::from(format!("invalid {} PDF location", source.name()));
    let inner = prefix.strip_prefix("epubcfi(/6/").ok_or_else(invalid)?;
    let page = match source {
        ReaderImportSource::Readest => inner.split('[').next(),
        ReaderImportSource::Foliate => inner.split(['[', '!', ')']).next(),
    };
    let step = page.and_then(|value| value.parse::<u32>().ok()).filter(|step| *step >= 2 && step % 2 == 0).ok_or_else(invalid)?;
    Ok(BookLocation::Page(step / 2 - 1))
}

pub(crate) fn reading_progress(progress: Option<[f64; 2]>) -> ReadProgress {
    let value = match progress {
        Some([current, total]) if current.is_finite() && total.is_finite() && total > 0.0 && current >= 0.0 && current <= total => (100.0 * (current / total)) as f32,
        _ => 0.0,
    };
    ReadProgress::new(value).unwrap_or(ReadProgress::ZERO)
}

pub(crate) fn reader_value<T>(value: Result<T, impl std::fmt::Display>) -> Option<T> {
    value.inspect_err(|error| log::warn!("skipped reader data: {error}")).ok()
}

#[cfg(test)]
use crate::ingestion::import_native::ingest_import_file;
#[cfg(test)]
use std::fs::File;

#[cfg(test)]
pub(crate) async fn test_importer(root: &Path) -> LibraryResources {
    let registry = library_registry::LibraryRegistry::open(root.join(".bokheim/account").to_string_lossy()).unwrap();
    let account = account_client::AccountSession::load(registry, "https://example.com".parse().unwrap()).unwrap();
    LibraryResources::open(crate::library::LibraryOpenOptions {
        id: library_model::LibraryId::new_v4(),
        root: root.to_string_lossy().into_owned(),
        database_locator: root.join("library.sqlite3").to_string_lossy().into_owned(),
        assets_locator: root.join(".bokheim/private-assets").to_string_lossy().into_owned(),
        default_sync_server_url: "https://example.com".parse().unwrap(),
        metadata_server_url: "http://127.0.0.1:1".into(),
        storage: account_contract::LibraryStorage::Local,
        reset_cloud_presence: false,
        reset_local_presence: false,
        account: library_services::account::LibraryAccount::new(&account),
        cpu: std::sync::Arc::new(cpu_host::NativeHost),
        root_failures: None,
    })
    .await
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingestion::reader_import::ImportMode;
    use cpu_contract::CpuHost;
    use serde_json::json;
    use std::fs;
    use std::sync::Arc;

    #[test]
    fn reader_progress_defaults_invalid_values_to_zero() {
        assert_eq!(reading_progress(None).value(), 0.0);
        for (ratio, expected) in [([0.0, 1.0], 0.0), ([1.0, 4.0], 25.0), ([1.0, 1.0], 100.0)] {
            assert_eq!(reading_progress(Some(ratio)).value(), expected);
        }
        for ratio in [[-1.0, 1.0], [2.0, 1.0], [0.0, 0.0], [1.0, -1.0], [f64::NAN, 1.0], [1.0, f64::INFINITY]] {
            assert_eq!(reading_progress(Some(ratio)).value(), 0.0);
        }
    }

    struct NoInspection;
    impl CpuHost for NoInspection {
        fn book(&self, task: cpu_contract::BookTask, reader: cpu_contract::BoxedCpuReader) -> client_platform_runtime::executor::BoxedBackendFuture<'_, Result<cpu_contract::CpuResponse, cpu_contract::CpuError>> {
            assert!(!matches!(task, cpu_contract::BookTask::Inspect { .. }), "reader import must reuse its inspection");
            cpu_host::NativeHost.book(task, reader)
        }
        fn request(&self, request: cpu_contract::CpuRequest) -> client_platform_runtime::executor::BoxedBackendFuture<'_, Result<cpu_contract::CpuResponse, cpu_contract::CpuError>> {
            cpu_host::NativeHost.request(request)
        }
    }

    #[tokio::test]
    async fn repeats_reuse_inspection_and_placement_but_general_transfers_verify_bytes() {
        use crate::ingestion::readest::{resolve_import, ReadestConfig};
        use library_model::ROOT_DIR_ID;
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let path = source.path().join("book.epub");
        fs::write(&path, include_bytes!("../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub")).unwrap();
        let book = json!({"hash":"reader-book","format":"EPUB","title":"Book","filePath":path});
        let mut importer = test_importer(destination.path()).await;

        let first = resolve_import(source.path(), serde_json::from_value(book.clone()).unwrap(), ReadestConfig::default()).unwrap().import(&importer, ROOT_DIR_ID, ImportMode::Copy, crate::ingestion::readest::prepare_state).await.unwrap();

        assert!(
            importer
                .database
                .run({
                    let hash = first.book_id;
                    move |database| database.has_import_inspection(&hash, BookFormat::Epub, book_inspection::inspection_version(BookFormat::Epub))
                })
                .await
                .unwrap()
        );
        let metadata = importer
            .database
            .run({
                let hash = first.book_id;
                move |database| database.local_book_metadata(hash).map(|metadata| metadata.state.addition.record)
            })
            .await
            .unwrap();
        assert!(!metadata.book.identifiers.is_empty(), "ordinary inspection includes page ISBN evidence");
        let published = destination.path().join("book.epub");
        let revision = library_files::filesystem::fingerprint(&published).unwrap();
        importer.cpu = Arc::new(NoInspection);
        let config = ReadestConfig { booknotes: vec![json!({"id":"new-note","type":"annotation","cfi":"epubcfi(/6/2!/4/2/1:0)","text":"New quote","createdAt":1})], ..Default::default() };

        let repeat = resolve_import(source.path(), serde_json::from_value(book).unwrap(), config).unwrap().import(&importer, ROOT_DIR_ID, ImportMode::Copy, crate::ingestion::readest::prepare_state).await.unwrap();

        assert!(!repeat.created);
        assert_eq!(
            importer
                .database
                .run({
                    let book_id = first.book_id;
                    move |database| database.annotations(book_id)
                })
                .await
                .unwrap()
                .len(),
            1,
            "cached inspection must still merge new reader notes"
        );
        let owned_hash = first.book_id;
        let state = importer.database.run(move |database| database.local_book_metadata(owned_hash).map(|metadata| metadata.state)).await.unwrap();
        assert_eq!(library_files::filesystem::fingerprint(&published).unwrap(), revision);
        let other_root = tempfile::tempdir().unwrap();
        let mut other = test_importer(other_root.path()).await;
        other.cpu = Arc::new(cpu_host::NativeHost);
        let transferred = other.import_transferred_book(ROOT_DIR_ID, "book.epub".into(), Box::new(File::open(&path).unwrap()), fs::metadata(&path).unwrap().len(), state.clone()).await.unwrap();
        assert!(
            !other
                .database
                .run({
                    let hash = *(&transferred.book_id);
                    let inspection_version = book_inspection::inspection_version(BookFormat::Epub);
                    move |database| database.has_import_inspection(&hash, BookFormat::Epub, inspection_version)
                })
                .await
                .unwrap(),
            "general transfers must not claim a current parser inspection"
        );
        assert!(importer.import_transferred_book(ROOT_DIR_ID, "book.epub".into(), Box::new(std::io::Cursor::new(b"wrong bytes")), b"wrong bytes".len() as u64, state).await.is_err());
        assert_eq!(fs::read_dir(destination.path()).unwrap().filter_map(Result::ok).filter(|entry| entry.file_name().to_string_lossy().contains(".part-")).count(), 0);
    }

    #[tokio::test]
    async fn ordinary_import_rejects_copied_bytes_changed_before_inspection() {
        use library_model::RelativeBookPath;
        let root = tempfile::tempdir().unwrap();
        let importer = test_importer(root.path()).await;
        let assets = &importer.storage;
        let copied = assets.stage_book(RelativeBookPath::parse("book.epub").unwrap(), Box::new(std::io::Cursor::new(b"original"))).await.unwrap();
        fs::write(copied.path(), b"replaced").unwrap();
        let error = ingest_import_file(&importer.database, &NoInspection, copied.path(), "book.epub".into(), Some(copied.copied_digest())).await.err().unwrap();
        assert!(error.to_string().contains("changed before inspection"));
    }

    #[tokio::test]
    async fn reader_pdfs_copy_move_and_repeat_with_normal_inspection_cache() {
        use crate::ingestion::readest::resolve_import;
        use filesystem_scanner::filesystem_scan::{discover, inspect};
        use library_model::ROOT_DIR_ID;
        const PDF: &[u8] = include_bytes!("../../../../shared/pdf-reader-core/tests/fixtures/cover-annotations.pdf");
        for mode in [ImportMode::Copy, ImportMode::Move] {
            let source = tempfile::tempdir().unwrap();
            let destination = tempfile::tempdir().unwrap();
            let path = source.path().join("book.pdf");
            fs::write(&path, PDF).unwrap();
            let book = json!({"hash":"reader-pdf","format":"PDF","title":"PDF book","author":"Reader author","filePath":path});
            let config = json!({"location":"epubcfi(/6/6!/4/2)","progress":[3,10],"booknotes":[{"type":"annotation","cfi":"ignored PDF annotation"}]});
            let mut importer = test_importer(destination.path()).await;

            let input = resolve_import(source.path(), serde_json::from_value(book.clone()).unwrap(), serde_json::from_value(config.clone()).unwrap()).unwrap();
            assert_eq!(input.skipped_pdf_annotations, 1);
            let first = input.import(&importer, ROOT_DIR_ID, mode, crate::ingestion::readest::prepare_state).await.unwrap();
            assert!(first.created);
            assert_eq!(path.exists(), mode == ImportMode::Copy);
            let owned_hash = first.book_id;
            let state = importer.database.run(move |database| database.local_book_metadata(owned_hash).map(|metadata| metadata.state)).await.unwrap();
            assert_ne!(state.addition.record.title, "PDF book");
            assert!(state.addition.pdf.is_some());
            assert!(state.addition.navigation.is_some());
            assert_eq!(
                importer
                    .database
                    .run({
                        let hash = *(&first.book_id);
                        move |database| database.reading_position(&hash)
                    })
                    .await
                    .unwrap()
                    ,
                Some(book_model::BookLocation::Page(2))
            );
            assert!(
                importer
                    .database
                    .run({
                        let hash = first.book_id;
                        move |database| database.has_import_inspection(&hash, BookFormat::Pdf, book_inspection::inspection_version(BookFormat::Pdf))
                    })
                    .await
                    .unwrap()
            );
            importer.cpu = Arc::new(NoInspection);
            fs::write(&path, PDF).unwrap();
            let repeat = resolve_import(source.path(), serde_json::from_value(book).unwrap(), serde_json::from_value(config).unwrap()).unwrap().import(&importer, ROOT_DIR_ID, mode, crate::ingestion::readest::prepare_state).await.unwrap();
            assert_eq!(repeat.book_id, first.book_id);
            assert!(!repeat.created);
            let owned_pdf_inspection_version = book_inspection::inspection_version(book_model::BookFormat::Pdf);
            let snapshot = importer.database.run(move |database| database.scan_snapshot(owned_pdf_inspection_version)).await.unwrap();
            let scan = discover(destination.path(), &snapshot);
            let inspected = inspect(destination.path(), &scan, &snapshot, &importer.cpu).await;
            assert!(inspected.readable);
            assert!(inspected.books.is_empty(), "unchanged reader PDFs must not be inspected by a later scan");
        }
    }

    #[tokio::test]
    async fn reader_pdf_without_a_header_fails_and_restores_move_source() {
        use crate::ingestion::readest::{resolve_import, ReadestBook, ReadestConfig};
        use library_model::ROOT_DIR_ID;
        for mode in [ImportMode::Copy, ImportMode::Move] {
            let source = tempfile::tempdir().unwrap();
            let destination = tempfile::tempdir().unwrap();
            let path = source.path().join("book.pdf");
            fs::write(&path, b"not a PDF").unwrap();
            let book: ReadestBook = serde_json::from_value(json!({"hash":"bad-pdf","format":"PDF","title":"PDF book","filePath":path})).unwrap();
            let importer = test_importer(destination.path()).await;

            assert!(resolve_import(source.path(), book, ReadestConfig::default()).unwrap().import(&importer, ROOT_DIR_ID, mode, crate::ingestion::readest::prepare_state).await.is_err());
            assert_eq!(fs::read(&path).unwrap(), b"not a PDF");
            assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn ordinary_pdf_moves_still_request_full_inspection() {
        struct RejectInspection;
        impl cpu_contract::CpuHost for RejectInspection {
            fn book(&self, _: cpu_contract::BookTask, _: cpu_contract::BoxedCpuReader) -> client_platform_runtime::executor::BoxedBackendFuture<'_, Result<cpu_contract::CpuResponse, cpu_contract::CpuError>> {
                Box::pin(async { Err(cpu_contract::CpuError::from("inspection requested")) })
            }
            fn request(&self, _: cpu_contract::CpuRequest) -> client_platform_runtime::executor::BoxedBackendFuture<'_, Result<cpu_contract::CpuResponse, cpu_contract::CpuError>> {
                panic!("unexpected CPU request")
            }
        }
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let path = source.path().join("book.pdf");
        fs::write(&path, b"%PDF-1.7\n").unwrap();
        let mut importer = test_importer(destination.path()).await;

        importer.cpu = Arc::new(RejectInspection);
        let error = importer.move_book_from_path(library_model::ROOT_DIR_ID, &path).await.unwrap_err();
        assert!(error.to_string().contains("inspection requested"), "{error}");
        assert!(path.is_file());
        assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 0);
    }
}

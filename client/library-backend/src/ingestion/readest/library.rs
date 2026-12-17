//! Default Readest discovery, group selection and whole-library imports.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::LibraryError;
use client_platform_runtime::executor::run_blocking;
use library_model::filenames;

use super::{ReadestBook, ReadestConfig, resolve_import};
use crate::ingestion::LibraryResources;
#[cfg(test)]
use crate::ingestion::reader_import::ImportMode;
use crate::ingestion::reader_import::reader_value;
use crate::ingestion::reader_import::{ImportReport, ReaderBookCounts, ReaderGroup, ReaderImportOptions, ReaderImportSource, ReaderLibrarySummary, import_books};

pub struct ReadestLibrary {
    directory: PathBuf,
    books: Vec<ReadestBook>,
}

impl ReadestLibrary {
    /// Prefer the native configured library, then the default Flatpak/Snap
    /// locations. Import selects one library; export may target several profiles.
    pub fn default_directory() -> Result<PathBuf, LibraryError> {
        directory_from_profiles(reader_interop::profiles::readest_directories()?)
    }

    pub(crate) fn load_default_sync() -> Result<Self, LibraryError> {
        Self::open(Self::default_directory()?)
    }

    /// Explicit paths are for backend integration and isolated fixture tests;
    /// the application always uses the default location.
    pub fn open(directory: impl AsRef<Path>) -> Result<Self, LibraryError> {
        let directory = directory.as_ref().to_owned();
        let path = directory.join("library.json");
        let bytes = fs::read(&path)?;
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&bytes)?;
        let books: Vec<ReadestBook> = entries.into_iter().filter(|book| book["deletedAt"].is_null() && matches!(book["format"].as_str(), Some("EPUB" | "PDF"))).map(serde_json::from_value).collect::<Result<Vec<_>, _>>()?;
        Ok(Self { directory, books })
    }

    pub fn summary(&self) -> ReaderLibrarySummary {
        let mut counts = ReaderBookCounts::default();
        let mut groups = BTreeMap::<String, ReaderBookCounts>::new();
        for book in &self.books {
            counts.include(book.format);
            let mut path = String::new();
            for component in book.group_name.as_deref().unwrap_or_default().split('/') {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(component);
                groups.entry(path.clone()).or_default().include(book.format);
            }
        }
        ReaderLibrarySummary { counts, groups: groups.into_iter().map(|(name, counts)| ReaderGroup { name, counts }).collect() }
    }

    pub async fn import(self, importer: &LibraryResources, options: ReaderImportOptions) -> Result<ImportReport, LibraryError> {
        let Self { directory, books } = self;
        let group = options.group.clone();
        let books = run_blocking(move || {
            books
                .into_iter()
                .filter(|book| group_matches(book.group_name.as_deref().unwrap_or_default(), group.as_deref()))
                .map(|book| {
                    let title = book.title.clone();
                    let resolved = (|| {
                        let hash = filenames::validate_component(&book.hash)?;
                        let config = match fs::read(directory.join(hash).join("config.json")) {
                            Ok(bytes) => reader_value(serde_json::from_slice(&bytes)).unwrap_or_default(),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ReadestConfig::default(),
                            Err(error) => return Err(error.into()),
                        };
                        resolve_import(&directory, book, config)
                    })();
                    (title, resolved)
                })
                .collect()
        })
        .await?;
        import_books(importer, ReaderImportSource::Readest, books, options, super::prepare_state).await
    }
}

fn configured_directory(data: &Path, config: &Path) -> Result<PathBuf, LibraryError> {
    let settings = match fs::read(config.join("settings.json")) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    reader_interop::profiles::readest_books_directory(data, settings.as_deref()).map_err(LibraryError::from)
}

fn directory_from_profiles(profiles: Vec<(PathBuf, PathBuf)>) -> Result<PathBuf, LibraryError> {
    for (data, config) in profiles {
        let directory = configured_directory(&data, &config)?;
        if directory.join("library.json").is_file() {
            return Ok(directory);
        }
    }
    Err(LibraryError::from("could not find Readest's library in its default locations"))
}

fn group_matches(name: &str, selected: Option<&str>) -> bool {
    match selected {
        None => true,
        Some("") => name.is_empty(),
        Some(selected) => name == selected || name.strip_prefix(selected).is_some_and(|rest| rest.starts_with('/')),
    }
}

pub(super) fn group_components(group: &str) -> Result<Vec<String>, LibraryError> {
    let mut components = vec!["Readest".to_owned()];
    if !group.is_empty() {
        for component in group.split('/') {
            let component = filenames::validate_component(component)?;
            if component.starts_with('.') {
                return Err(LibraryError::from("dot-prefixed library directories are unsupported"));
            }
            components.push(component);
        }
    }
    Ok(components)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::import::operation::ImportOperation;
    use book_model::{BookLocation, EpubCfi, EpubCfiScope};
    use serde_json::json;

    #[test]
    fn group_selection_includes_descendants_but_not_shared_prefixes() {
        assert!(group_matches("Dator/Programmering/Rust", Some("Dator/Programmering")));
        assert!(group_matches("Dator/Programmering", Some("Dator/Programmering")));
        assert!(!group_matches("Dator/ProgrammeringExtra", Some("Dator/Programmering")));
        assert!(!group_matches("Dator", Some("Dator/Programmering")));
        assert!(group_matches("", Some("")));
        assert!(!group_matches("Dator", Some("")));
    }

    #[test]
    fn library_summary_counts_groups_without_deleted_or_unsupported_entries() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("library.json"),
            serde_json::to_vec(&json!([
                {"hash":"a","title":"A","format":"EPUB","groupName":"Dator/Programmering/Rust"},
                {"hash":"b","title":"B","format":"PDF","groupName":"Dator/Programmering"},
                {"hash":"c","title":"C","format":"EPUB"},
                {"format":"HTML"}, {"deletedAt":1,"format":"PDF"}
            ]))
            .unwrap(),
        )
        .unwrap();
        let source = ReadestLibrary::open(root.path()).unwrap();
        let summary = source.summary();
        assert_eq!(summary.counts, ReaderBookCounts { epub: 2, pdf: 1 });
        assert_eq!(summary.groups.iter().find(|g| g.name == "Dator/Programmering").unwrap().counts.total(), 2);
        assert_eq!(summary.groups.iter().find(|g| g.name.is_empty()).unwrap().counts.total(), 1);
    }
    use crate::ingestion::reader_import::test_importer as importer;

    const FIRST: &[u8] = include_bytes!("../../../crates/book-inspection/tests/fixtures/back-matter-evidence.epub");
    const SECOND: &[u8] = include_bytes!("../../../tests/fixtures/cloud-cover.epub");

    fn source(root: &Path) {
        let books = [("first", "First book", "Dator/Programmering", FIRST), ("second", "Second book", "Dator/Programmering/Rust", SECOND), ("excluded", "Excluded book", "Dator/ProgrammeringExtra", FIRST)];
        let mut entries = Vec::new();
        for (hash, title, group, bytes) in books {
            let file = root.join(format!("{hash}.epub"));
            fs::write(&file, bytes).unwrap();
            entries.push(json!({"hash":hash,"title":title,"format":"EPUB","groupName":group,"filePath":file}));
        }
        fs::write(root.join("library.json"), serde_json::to_vec(&entries).unwrap()).unwrap();
        fs::create_dir(root.join("first")).unwrap();
        fs::write(
            root.join("first/config.json"),
            serde_json::to_vec(&json!({
                "location":"epubcfi(/6/4)", "progress":[2,10],
                "booknotes":[{"id":"fixture","type":"annotation","cfi":"epubcfi(/6/4!/4/2,/1:0,/1:1)",
                    "text":"A","note":"Fixture note","color":"red","style":"highlight","createdAt":1,"updatedAt":2}]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn options(mode: ImportMode) -> ReaderImportOptions {
        ReaderImportOptions { parent_id: library_model::ROOT_DIR_ID, group: Some("Dator/Programmering".into()), mode }
    }

    #[tokio::test]
    async fn selected_group_copies_state_and_reuses_the_unified_subtree_on_retry() {
        let source_root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        source(source_root.path());
        let original_json = fs::read(source_root.path().join("library.json")).unwrap();
        let mut importer = importer(destination.path()).await;

        let mut options = options(ImportMode::Copy);
        let owned_parent_id = *(&library_model::ROOT_DIR_ID);
        let owned_name = "Target".to_owned();
        let parent = importer.database.run(move |database| database.create_directory(&owned_parent_id, &owned_name)).await.unwrap().id;
        options.parent_id = parent;
        let report = ImportOperation::new(String::new()).1.run(ReadestLibrary::open(source_root.path()).unwrap().import(&importer, options.clone())).await;
        assert_eq!(report.imported, 2);
        assert!(report.failures.is_empty());
        assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 2);
        assert!(destination.path().join("Target/Readest/Dator/Programmering/first.epub").is_file());
        assert!(destination.path().join("Target/Readest/Dator/Programmering/Rust/second.epub").is_file());
        assert!(!destination.path().join("Readest").exists());
        let owned_checksum = blake3::hash(FIRST).into();
        let hash = importer.database.run(move |database| database.book_for_local_content(owned_checksum)).await.unwrap().unwrap();
        assert_eq!(importer.database.run(move |database| database.reading_position(&hash)).await.unwrap(), Some(BookLocation::Epub(EpubCfi::parse_with_scope("epubcfi(/6/4)", EpubCfiScope::Publication).unwrap())));
        let annotations = importer.database.run(move |database| database.annotations(hash)).await.unwrap();
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].note, "Fixture note");
        let repeated = ImportOperation::new(String::new()).1.run(ReadestLibrary::open(source_root.path()).unwrap().import(&importer, options)).await;
        assert_eq!((repeated.imported, repeated.already_present), (0, 2));
        assert_eq!(importer.database.run(move |database| database.annotations(hash)).await.unwrap(), annotations);
        assert_eq!(fs::read(source_root.path().join("library.json")).unwrap(), original_json);
        assert_eq!(fs::read(source_root.path().join("first.epub")).unwrap(), FIRST);
        assert_eq!(fs::read_dir(destination.path().join("Target")).unwrap().filter_map(Result::ok).filter(|entry| entry.file_name().to_string_lossy().starts_with("Readest")).count(), 1);
    }

    #[tokio::test]
    async fn a_bad_config_defaults_reader_state_and_does_not_block_import() {
        let source_root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        source(source_root.path());
        fs::write(source_root.path().join("first/config.json"), b"invalid JSON").unwrap();
        let mut importer = importer(destination.path()).await;

        let report = ImportOperation::new(String::new()).1.run(ReadestLibrary::open(source_root.path()).unwrap().import(&importer, options(ImportMode::Move))).await;
        assert_eq!((report.imported, report.failures.len()), (2, 0));
        assert!(!source_root.path().join("first.epub").exists());
        assert!(!source_root.path().join("second.epub").exists());
    }

    #[tokio::test]
    async fn invalid_group_paths_cannot_escape_the_import_subtree_or_move_a_source() {
        let source_root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        source(source_root.path());
        let path = source_root.path().join("library.json");
        let mut entries: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        entries.truncate(1);
        entries[0]["groupName"] = json!("../outside");
        fs::write(&path, serde_json::to_vec(&entries).unwrap()).unwrap();
        let mut importer = importer(destination.path()).await;

        let options = ReaderImportOptions { group: None, ..options(ImportMode::Move) };
        let report = ImportOperation::new(String::new()).1.run(ReadestLibrary::open(source_root.path()).unwrap().import(&importer, options)).await;
        assert_eq!(report.failures.len(), 1);
        assert!(source_root.path().join("first.epub").is_file());
        assert!(!destination.path().join("Readest").exists());
        assert_eq!(importer.database.run(move |database| database.book_count()).await.unwrap(), 0);
    }
}

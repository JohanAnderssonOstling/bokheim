//! Validate imports and place their files. Native imports then use the
//! scanner path for inspection and registration.

use crate::LibraryError;
use crate::database::LibraryDatabase;
use book_model::{BookFormat, BookRecord};
#[cfg(target_arch = "wasm32")]
use content_address::BookId;
#[cfg(target_arch = "wasm32")]
use cpu_contract::{Inspect, as_cpu_reader, submit_book};
use library_files::asset_store::StagedBook;
use library_model::DirId;
#[cfg(target_arch = "wasm32")]
use library_model::ObservedBookContent;
use library_model::filenames;

use crate::ingestion::{BookImportResult, LibraryResources, ReaderStatePreparation};
use std::path::PathBuf;

pub(crate) struct ValidatedImport {
    pub(crate) parent_id: DirId,
    pub(crate) file_name: String,
    pub(crate) format: BookFormat,
}

impl ValidatedImport {
    pub(crate) fn new(parent_id: DirId, file_name: &str) -> Result<Self, LibraryError> {
        let file_name = filenames::validate_component(file_name)?;
        let format = BookFormat::from_file_name(&file_name).ok_or("only EPUB, PDF, DRM-free MOBI/AZW/AZW3, FB2, CBZ, and M4B files can be added to a library")?;
        Ok(Self { parent_id, file_name, format })
    }
}

pub(crate) async fn validate_import_destination(db: &LibraryDatabase, parent_id: &DirId) -> Result<(), LibraryError> {
    if !db
        .query({
            let directory = *parent_id;
            move |database| database.is_live_destination(&directory)
        })
        .await?
    {
        return Err(format!("library folder does not exist: {parent_id}").into());
    }
    Ok(())
}

impl LibraryResources {
    pub(crate) async fn validate_import(&self, parent_id: &DirId, file_name: &str) -> Result<ValidatedImport, LibraryError> {
        let import = ValidatedImport::new(*parent_id, file_name)?;
        validate_import_destination(&self.database, parent_id).await?;
        Ok(import)
    }

    pub(crate) async fn finish_import(&self, import: ValidatedImport, staged: StagedBook, catalog_record: Option<BookRecord>, reader: Option<(PathBuf, ReaderStatePreparation)>) -> Result<BookImportResult, LibraryError> {
        self.report_importing(&import.file_name);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let checksum = staged.byte_checksum();
            let published = crate::placement::publish_import_file(&self.storage, &self.database, import.parent_id, &import.file_name, staged, import.format == BookFormat::Mp3Folder, None).await?;
            let path = self.storage.native_library_root().join(published.relative_path.trim_start_matches('/'));
            let copied = published.fingerprint.filter(|_| published.published && import.format != BookFormat::Mp3Folder).map(|fingerprint| library_model::CopiedFileContent { checksum, fingerprint });
            self.import_filesystem_book(path, copied, catalog_record, reader.map(|(_, prepare)| prepare)).await
        }
        #[cfg(target_arch = "wasm32")]
        {
            let byte_checksum = staged.byte_checksum();
            let content = if import.format == BookFormat::Mp3Folder {
                ObservedBookContent::Audiobook { content_hash: self.staged_audiobook_content(&staged).await?, archive_checksum: Some(byte_checksum) }
            } else {
                ObservedBookContent::File(byte_checksum)
            };
            let (source_identity, verified_reader) = if import.format == BookFormat::Pdf {
                let mut reader = staged.open_reader().await?;
                crate::executor::run_blocking(move || -> Result<_, LibraryError> {
                    let source_identity = book_inspection::pdf_source_identity::read(&mut reader).ok().flatten();
                    std::io::Seek::rewind(&mut reader)?;
                    Ok((source_identity, Some(reader)))
                })
                .await??
            } else {
                (None, None)
            };
            let observation = library_database::BookObservation { content, source_identity, format: import.format, known: None };
            let plan = self.database.query(move |database| database.plan_book_inspections(&[observation])).await?.pop().expect("one observed book");
            let book_id = plan.book_id;
            let inspection = if plan.inspect {
                let reader = match verified_reader {
                    Some(reader) => reader,
                    None => staged.open_reader().await?,
                };
                Some(
                    submit_book(
                        &*self.cpu,
                        Inspect { source_name: import.file_name.clone(), format: import.format, book_id: Some(BookId::from_initial_content(byte_checksum)), declared_pdf: None, cached_pdf: plan.cached_pdf },
                        as_cpu_reader(reader),
                    )
                    .await?,
                )
            } else {
                None
            };
            let format = import.format;
            let size_bytes = staged.size_bytes();
            let saved_navigation = if inspection.is_none() && reader.is_some() { self.database.query(move |database| database.book_toc(&book_id).map(Some)).await? } else { None };
            let (metadata, reader, mut warnings) = crate::executor::run_blocking(move || -> Result<_, LibraryError> {
                let (reader, warnings) = crate::ingestion::prepare_reader_state(book_id, inspection.as_ref().map(|inspection| inspection.toc.as_slice()).or(saved_navigation.as_deref()).unwrap_or_default(), reader);
                let metadata = inspection.map(|inspection| library_database::prepare_book_addition(&book_id, format, inspection)).transpose()?;
                Ok((metadata, reader, warnings))
            })
            .await??;
            let (created, reader_error) = self
                .database
                .publish_book(staged, move |database, publication| {
                    let mut published = publication?;
                    published.name = import.file_name;
                    let created = database.register_book(library_database::BookRegistration { source_identity, content, parent_id: import.parent_id, format, book_id, size_bytes, metadata, published }, true, catalog_record)?;
                    let reader_error = reader.and_then(|reader| database.apply_import_reader_state(book_id, reader).unwrap_or_else(Some));
                    Ok((created, reader_error))
                })
                .await?;
            if let Some(error) = reader_error {
                warnings.push(format!("Book imported; reader state could not be applied: {error}"));
            }
            crate::library::import::operation::imported_book(book_id, created);
            Ok(BookImportResult { book_id, warnings })
        }
    }
}

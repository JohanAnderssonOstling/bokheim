//! The shared import path: validate the destination, prepare folders,
//! inspect the book, publish its bytes, and commit the addition.

use crate::LibraryError;
use book_model::{BookFormat, BookRecord};
#[cfg(target_arch = "wasm32")]
use cpu_contract::{Inspect, as_cpu_reader, submit_book};
use library_database::DatabaseClient;
use library_files::asset_store::StagedBook;
use library_model::DirId;
use library_model::filenames;

#[cfg(not(target_arch = "wasm32"))]
use crate::ingestion::import_native::ingest_import_file;
use crate::ingestion::{BookImportResult, LibraryResources};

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

pub(crate) async fn validate_import_destination(db: &DatabaseClient, parent_id: &DirId) -> Result<(), LibraryError> {
    if !db
        .run({
            let directory = *(parent_id);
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

    pub(crate) async fn finish_import(&self, import: ValidatedImport, staged: StagedBook, catalog_record: Option<BookRecord>) -> Result<BookImportResult, LibraryError> {
        self.report_importing(&import.file_name);
        #[cfg(not(target_arch = "wasm32"))]
        let (inspection, source_identity, audiobook_content_hash) = {
            let ingested = ingest_import_file(&self.database, &*self.cpu, staged.path(), import.file_name.clone(), Some(staged.copied_digest())).await?;
            (Some(ingested.inspection), ingested.source_identity, ingested.audiobook_content_hash)
        };
        #[cfg(target_arch = "wasm32")]
        let inspection = {
            let owned_hash = *(&staged.book_id());
            let owned_format = import.format;
            let owned_inspection_version = book_inspection::inspection_version(import.format);
            let reuse = import.format != BookFormat::Pdf && self.database.run(move |database| database.has_import_inspection(&owned_hash, owned_format, owned_inspection_version)).await?;
            if reuse {
                None
            } else {
                let reader = staged.open_reader().await?;
                Some(
                    submit_book(
                        &*self.cpu,
                        Inspect {
                            source_name: import.file_name.clone(),
                            format: import.format,
                            book_id: Some(staged.book_id()),
                            declared_pdf: None,
                            cached_pdf: if import.format == BookFormat::Pdf {
                                let checksum = staged.byte_checksum();
                                self.database.run(move |database| database.cached_pdf_reader(checksum)).await?
                            } else {
                                None
                            },
                        },
                        as_cpu_reader(reader),
                    )
                    .await?,
                )
            }
        };

        let byte_checksum = staged.byte_checksum();
        #[cfg(target_arch = "wasm32")]
        let source_identity = None;
        #[cfg(target_arch = "wasm32")]
        let audiobook_content_hash = if import.format == BookFormat::Mp3Folder { Some(self.staged_audiobook_content(&staged).await?) } else { None };
        let book_id = self.database.run(move |database| database.resolve_observed_content(Some(byte_checksum), audiobook_content_hash, source_identity, None)).await?;
        let (_lease, commit) = self.prepare_staged_import(import, staged, book_id, inspection, source_identity, audiobook_content_hash).await?;
        let created = self.commit_import(commit, catalog_record).await?;
        drop(_lease);
        self.request_book_preparation([book_id]);
        crate::library::import::operation::imported_book(book_id, created);
        Ok(BookImportResult { book_id, created, warnings: Vec::new() })
    }
}

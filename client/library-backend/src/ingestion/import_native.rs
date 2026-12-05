//! Imports of files already stored by a caller. Completion uses the shared workflow.

use crate::LibraryError;
use crate::placement::stage_import;
use book_inspection::InspectedBook;
use book_model::BookFormat;
use client_platform_runtime::{executor::run_blocking, filesystem as fs};
use content_address::{BookId, ContentHash, hash_file};
use cpu_contract::CpuHost;
use filesystem_scanner::ingestion::{IngestedFile, ingest_file_with_inspection_caches};
use library_database::DatabaseClient;
use library_files::filesystem::fingerprint;
use library_model::DirId;
use std::io;
use std::path::{Path, PathBuf};

use crate::ingestion::{BookImportResult, LibraryResources};

impl LibraryResources {
    /// Reuse a current verified revision, hashing only unfamiliar local bytes.
    pub(crate) async fn verified_import_file(&self, book: BookId, parent: DirId, path: PathBuf, checksum: ContentHash) -> Result<Option<(u64, u64)>, LibraryError> {
        let known_revision = self.database.run(move |database| database.local_content_revision(book, parent, checksum)).await?;
        run_blocking(move || {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => return Ok(None),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(LibraryError::from(error)),
            };
            let before = fingerprint(&path)?;
            if (known_revision != Some(before) && hash_file(&mut fs::open(&path)?)? != checksum) || fingerprint(&path)? != before {
                return Ok(None);
            }
            Ok(Some((before, metadata.len())))
        })
        .await?
    }

    pub async fn import_stored_book(&self, parent_id: DirId, file_name: String, location: PathBuf) -> Result<BookImportResult, LibraryError> {
        let import = self.validate_import(&parent_id, &file_name).await?;
        let source = fs::File::open(&location)?;
        let staged = stage_import(&self.storage, &self.database, parent_id, &import.file_name, Box::new(source)).await?;
        self.finish_import(import, staged, None).await
    }
}

pub(crate) async fn ingest_import_file(database: &DatabaseClient, cpu: &dyn CpuHost, source: &Path, name: String, verified: Option<(ContentHash, u64, u64)>) -> Result<IngestedFile, LibraryError> {
    let format = BookFormat::from_file_name(&name).ok_or("unsupported book format")?;
    Ok(ingest_file_with_inspection_caches(
        source.to_owned(),
        name,
        cpu,
        verified,
        async |hash| {
            if format == BookFormat::Pdf { database.run(move |database| database.cached_pdf_reader(hash)).await.map_err(io::Error::other) } else { Ok(None) }
        },
        async |hash| cached_inspection(database, format, hash).await,
    )
    .await?)
}

async fn cached_inspection(database: &DatabaseClient, format: BookFormat, checksum: ContentHash) -> io::Result<Option<InspectedBook>> {
    let Some(identity) = database.run(move |database| database.book_for_local_content(checksum)).await.map_err(io::Error::other)? else { return Ok(None) };
    let owned_version = book_inspection::inspection_version(format);
    let mut inspection = database.run(move |database| database.cached_import_inspection(identity, format, owned_version)).await.map_err(io::Error::other)?;
    if let Some(pdf) = inspection.as_mut().and_then(|inspection| inspection.pdf.as_mut()) {
        if !pdf.valid_for(&identity) {
            return Err(io::Error::other("cached PDF metadata has a different identity"));
        }
        // Inspection describes these byte hashes; the
        // import commit retargets them back to the stable library ID.
        pdf.book_id = BookId::from_initial_content(checksum);
    }
    Ok(inspection)
}

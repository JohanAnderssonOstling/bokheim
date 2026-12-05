//! Native file imports by moving the source into the library.

use std::path::Path;

use crate::LibraryError;
use client_platform_runtime::executor::run_blocking;
use filesystem_scanner::ingestion::fingerprint as ingestion_fingerprint;
use library_database::{FilesystemScan, InspectedFilesystemScan};
use library_files::filesystem::fingerprint;
use library_files::import_move::ImportMove;
use library_model::{DirId, ImportProgress};

use crate::ingestion::import::ValidatedImport;
use crate::ingestion::import_native::ingest_import_file;
use crate::ingestion::{BookImportResult, LibraryResources};

impl LibraryResources {
    pub async fn move_book_from_path(&self, parent: DirId, source: &Path) -> Result<BookImportResult, LibraryError> {
        let name = source.file_name().and_then(|name| name.to_str()).ok_or("invalid source filename")?.to_owned();
        ValidatedImport::new(parent, &name)?;
        let destination = self.import_destination(parent).await?;
        let source = source.to_owned();
        let source = run_blocking(move || ImportMove::prepare(&source)).await??;

        self.report_importing(&name);
        let mut ingested = ingest_import_file(&self.database, &*self.cpu, source.path(), name.clone(), None).await?;
        let mut warnings = Vec::new();
        let checksum = ingested.byte_checksum.ok_or("import has no byte checksum")?;
        let identity = self.database.run(move |database| database.resolve_observed_content(Some(checksum), ingested.audiobook_content_hash, ingested.source_identity, None)).await?;
        let assets = self.storage.clone();
        run_blocking(move || assets.remember_local_content(identity, checksum)).await??;
        let _lease = self.lease_import_book(identity).await?;
        // A folder moved while inspection ran must not receive a stale
        // physical publication under its old path.
        if self.prepared_import_destination(parent).await? != destination {
            return Err(LibraryError::from("destination folder changed during import"));
        }
        let existing_name = self.database.run(move |database| database.transfer_destination_name(&identity, &parent)).await?;
        let version = book_inspection::inspection_version(book_model::BookFormat::Pdf);
        let mut snapshot = self.database.run(move |database| database.import_snapshot(version)).await?;
        let reuse = match existing_name {
            Some(name) => {
                let path = destination.join(name);
                self.verified_import_file(identity, parent, path.clone(), checksum).await?.map(|(revision, _)| (path, revision))
            }
            None => None,
        };
        let ingested_fingerprint = ingested.fingerprint;
        let occupied = self.database.run(move |database| database.shared_occupied_file_names(&parent)).await?;
        let publish_destination = destination.clone();
        let updates = crate::library::import::operation::import_progress();
        let (path, revision, cleanup) = run_blocking(move || -> Result<_, LibraryError> {
            if ingestion_fingerprint(source.path())? != ingested_fingerprint {
                return Err(LibraryError::from("source changed after import inspection; retry the import"));
            }
            let (path, cleanup) = match reuse {
                Some((path, revision)) => {
                    if fingerprint(&path)? != revision {
                        return Err(LibraryError::from("existing book changed during move"));
                    }
                    (path, Some(source))
                }
                None => source.publish(&publish_destination, &occupied, &mut |copied_bytes, total_bytes| {
                    updates(ImportProgress::Copying { name: name.clone(), copied_bytes, total_bytes });
                })?,
            };
            let revision = fingerprint(&path)?;
            Ok((path, revision, cleanup))
        })
        .await??;
        if fingerprint(&path)? != revision {
            return Err(LibraryError::from("published book changed during move"));
        }
        // Publication is final. Failures below leave the book for normal scanning.
        if self.prepared_import_destination(parent).await? != destination {
            return Err(LibraryError::from("destination folder changed during import"));
        }
        let name = path.file_name().and_then(|name| name.to_str()).ok_or("invalid published filename")?.to_owned();
        let owned_name = name.to_owned();
        let relative = self.database.run(move |database| database.native_book_path(parent, &owned_name)).await?.ok_or("destination folder is missing")?;
        ingested.fingerprint = ingestion_fingerprint(&path)?;
        let observed_revision = ingested.fingerprint;
        let physical_size_bytes = Some(ingested.size_bytes);
        let observed = ingested.at_placement(parent, name.clone(), relative.to_string(), physical_size_bytes);
        let (admitted, _) = self.admit_filesystem_batch(&mut snapshot, &FilesystemScan { readable: true, ..Default::default() }, InspectedFilesystemScan { readable: true, books: vec![observed] }, true).await?;
        let created = admitted.iter().any(|book| book.book_id == identity && book.created);
        if self.database.run(move |database| database.observed_book_at_revision(parent, &name, observed_revision)).await? != Some(identity) {
            return Err(LibraryError::from("published book changed during admission; retry the import"));
        }
        if let Some(source) = cleanup {
            if let Err(error) = run_blocking(move || source.remove_source(&path, revision)).await.map_err(LibraryError::from).and_then(|result| result.map_err(LibraryError::from)) {
                log::warn!("import committed: {error}");
                warnings.push(error.to_string());
            }
        }
        let imported = BookImportResult { book_id: identity, created, warnings };
        drop(_lease);
        Ok(imported)
    }
}

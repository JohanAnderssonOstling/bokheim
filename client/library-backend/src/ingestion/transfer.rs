//! Verified transfers preserve the source identity and reader state.
use crate::LibraryError;
use crate::ingestion::LibraryResources;
use crate::ingestion::import::validate_import_destination;
use crate::placement::stage_import;
use book_model::BookFormat;
use library_database::BookRegistration;
use library_database::transfer::{BookTransferState, ImportedBook};
use library_files::BoxedBookReader;
use library_model::{DirId, ObservedBookContent};

// A metadata-only placement may still be named "Untitled". Keep its known
// format recognizable when publishing it as a library file.
fn transfer_file_name(name: &str, format: BookFormat) -> Result<String, LibraryError> {
    let name = library_model::filenames::validate_component(name)?;
    if format == BookFormat::Mp3Folder || BookFormat::from_file_name(&name) == Some(format) {
        return Ok(name);
    }
    let requested = format!("{}.{}", name, format.canonical_extension());
    Ok(library_model::filenames::validate_component(&requested).unwrap_or_else(|_| library_model::numbered_file_name(&requested, 1)))
}

impl LibraryResources {
    /// The source length pins transfers whose stable identity has no checksum yet.
    pub async fn import_transferred_book(&self, parent_id: DirId, file_name: String, reader: BoxedBookReader, size_bytes: u64, state: BookTransferState) -> Result<ImportedBook, LibraryError> {
        state.validate()?;
        validate_import_destination(&self.database, &parent_id).await?;
        let format = state.addition.facts.format;
        let file_name = transfer_file_name(&file_name, format)?;
        let copied = stage_import(&self.storage, &self.database, parent_id, &file_name, reader).await?;
        let staged = copied.verify_transfer_bytes(state.byte_checksum, size_bytes)?;
        let byte_checksum = staged.byte_checksum();
        let content =
            if format == BookFormat::Mp3Folder { ObservedBookContent::Audiobook { content_hash: self.staged_audiobook_content(&staged).await?, archive_checksum: Some(byte_checksum) } } else { ObservedBookContent::File(byte_checksum) };
        let book_id = state.book_id;
        let published = crate::placement::publish_import_file(&self.storage, &self.database, parent_id, &file_name, staged, format == BookFormat::Mp3Folder, Some(book_id)).await?;
        let storage = self.storage.clone();
        let created = self
            .database
            .run(move |database| {
                let missing_files = database.book_paths(&book_id)?.into_iter().filter(|path| !storage.placement_file_exists(path)).collect();
                database.register_transferred_book(
                    BookRegistration { source_identity: None, content, parent_id, format, book_id, size_bytes, metadata: None, published },
                    state,
                    missing_files,
                )
            })
            .await?;
        Ok(ImportedBook { book_id, created })
    }
}

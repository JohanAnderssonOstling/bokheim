//! Verified transfers preserve the source identity and reader state.
use crate::LibraryError;
use crate::ingestion::LibraryResources;
use crate::ingestion::import::{ValidatedImport, validate_import_destination};
use crate::placement::stage_import;
use book_model::BookFormat;
use library_database::transfer::{BookTransferState, ImportedBook};
use library_files::BoxedBookReader;
use library_model::DirId;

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
    pub async fn import_transferred_book(&self, parent_id: DirId, file_name: String, reader: BoxedBookReader, size_bytes: u64, mut state: BookTransferState) -> Result<ImportedBook, LibraryError> {
        validate_import_destination(&self.database, &parent_id).await?;
        let format = state.addition.facts.format;
        let import = ValidatedImport { parent_id, file_name: transfer_file_name(&file_name, format)?, format };
        let copied = stage_import(&self.storage, &self.database, parent_id, &import.file_name, reader).await?;
        let staged = copied.verify_transfer_bytes(state.byte_checksum, Some(size_bytes))?;
        state.validate()?;
        let byte_checksum = staged.byte_checksum();
        state.byte_checksum = Some(byte_checksum);
        let audiobook_content_hash = if format == BookFormat::Mp3Folder { Some(self.staged_audiobook_content(&staged).await?) } else { None };
        let book_id = state.book_id;
        let (_lease, commit) = self.prepare_staged_import(import, staged, book_id, None, None, audiobook_content_hash).await?;
        let created = self.database.run(move |database| database.commit_transfer_import(commit, state)).await?;
        self.events.contents_changed();
        drop(_lease);
        self.request_book_preparation([book_id]);
        Ok(ImportedBook { book_id, created })
    }
}

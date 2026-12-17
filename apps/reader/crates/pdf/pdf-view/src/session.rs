#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Session = Arc<PdfDocumentSession>;
#[cfg(target_arch = "wasm32")]
pub(crate) use pdf_reader_core::browser::BrowserSession as Session;

use book_model::PdfReaderMetadata;
use pdf_reader_core::{PdfDocumentSession, PdfResult};
use std::io::{Read, Seek};

/// An opened PDF session, prepared asynchronously before creating its view.
pub struct PdfPreparation {
    pub(crate) session: Session,
}

impl PdfPreparation {
    /// Metadata must describe the same file revision as the reader.
    pub async fn from_reader<R>(source_name: String, reader: R, metadata: Option<PdfReaderMetadata>) -> PdfResult<Self>
    where
        R: Read + Seek + Send + 'static,
    {
        let open = move || match metadata {
            Some(metadata) => {
                let book_id = metadata.book_id;
                PdfDocumentSession::from_reader_with_metadata(source_name, reader, &book_id, Some(metadata))
            }
            None => PdfDocumentSession::from_reader(source_name, reader),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let session = Arc::new(PdfDocumentSession::load_async(open).await?);
        #[cfg(target_arch = "wasm32")]
        let session = Session::load(open).await?;
        Ok(Self { session })
    }
}

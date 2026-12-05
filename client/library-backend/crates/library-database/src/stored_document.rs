//! Whole-document projections use the shared persisted codec.

use crate::DatabaseError;
use serde::{Serialize, de::DeserializeOwned};
use sync_common::wire;

pub(crate) fn encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, DatabaseError> {
    wire::encode(value).map_err(DatabaseError::from)
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DatabaseError> {
    wire::decode(bytes, wire::MAX_DECODED_RESPONSE_BYTES).map_err(DatabaseError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{BookTocEntry, PdfReaderMetadata, PdfPageSize};

    #[test]
    fn binary_documents_preserve_navigation_and_pdf_metadata() {
        let toc = vec![BookTocEntry { title: "Part I".into(), target: "part.xhtml".into(), children: vec![BookTocEntry::default()] }];
        for bytes in [encode(&toc).unwrap()] {
            assert_eq!(decode::<Vec<BookTocEntry>>(&bytes).unwrap(), toc);
        }
        let pdf = PdfReaderMetadata { version: 2, book_id: book_model::BookId::from_bytes([0xaa; 32]), pages: vec![PdfPageSize { width_points: 595.0, height_points: 842.0 }; 100] };
        let binary = encode(&pdf).unwrap();
        let json = serde_json::to_vec(&pdf).unwrap();
        assert!(binary.len() * 3 < json.len());
        assert_eq!(decode::<PdfReaderMetadata>(&binary).unwrap(), pdf);
        let mut corrupt = binary;
        corrupt.push(0);
        assert!(decode::<PdfReaderMetadata>(&corrupt).is_err());
    }
}

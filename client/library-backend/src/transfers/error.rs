//! Translate transport failures once, where requests enter the backend.
use crate::LibraryError;
use operation_failure::{Failure, OperationError};
use sync_common::api::assets::BlobManifestRejectionReason;
use sync_transport::{AssetResponseError, SyncRequestError};

pub(super) fn authentication_required() -> LibraryError {
    OperationError::classified(Failure::SignInRequired, "authentication access token was rejected").into()
}

pub(super) fn request_error(error: SyncRequestError) -> LibraryError {
    match error {
        SyncRequestError::AuthenticationRequired => authentication_required(),
        error => LibraryError::from(error),
    }
}

pub(super) fn asset_error(error: AssetResponseError) -> LibraryError {
    match error {
        AssetResponseError::AuthenticationRequired => authentication_required(),
        AssetResponseError::StorageQuotaExceeded => OperationError::classified(Failure::CloudStorageFull, "book storage quota exceeded").into(),
        error => LibraryError::from(error),
    }
}

pub(super) fn upload_admission_error(reason: BlobManifestRejectionReason) -> LibraryError {
    let message = format!("server rejected upload admission: {reason:?}");
    match reason {
        BlobManifestRejectionReason::QuotaExceeded => OperationError::classified(Failure::CloudStorageFull, message).into(),
        _ => LibraryError::from(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_failure::Classified;
    use sync_common::api::assets::BlobManifestRejectionReason;

    #[test]
    fn account_quota_remains_distinct_from_local_disk_and_invalid_books() {
        let admission = upload_admission_error(BlobManifestRejectionReason::QuotaExceeded);
        assert_eq!(admission.failure(), Some(operation_failure::Failure::CloudStorageFull));
        let interrupted = asset_error(sync_transport::AssetResponseError::StorageQuotaExceeded);
        assert_eq!(interrupted.failure(), Some(operation_failure::Failure::CloudStorageFull));
        assert_eq!(upload_admission_error(BlobManifestRejectionReason::InvalidSize).failure(), None);
        assert_eq!(LibraryError::from(std::io::Error::from(std::io::ErrorKind::StorageFull)).failure(), Some(operation_failure::Failure::StorageFull));
    }
}

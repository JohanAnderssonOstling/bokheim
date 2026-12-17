use library_database::DatabaseError;
use operation_failure::{Classified, Failure};
use sync_transport::SyncRequestError;

pub type SyncResult<T> = Result<T, SyncError>;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("synchronization authentication is required: {0}")]
    AuthenticationRequired(#[source] Failure),
    #[error("the synchronization cursor was rejected after recovery")]
    CursorRejected,
    #[error("{0}")]
    Failed(#[source] DatabaseError),
}
impl SyncError {
    pub fn failed(error: impl Into<DatabaseError>) -> Self {
        Self::Failed(error.into())
    }
}
impl From<SyncRequestError> for SyncError {
    fn from(error: SyncRequestError) -> Self {
        match error {
            SyncRequestError::AuthenticationRequired => Self::AuthenticationRequired(Failure::SignInRequired),
            SyncRequestError::CursorRejected => Self::CursorRejected,
            error => Self::failed(error),
        }
    }
}
macro_rules! failed_from {
    ($($error:ty),+ $(,)?) => {$(
        impl From<$error> for SyncError {
            fn from(error: $error) -> Self { Self::failed(error) }
        }
    )+};
}
failed_from!(&str, DatabaseError, account_client::AccountSessionError, account_contract::http::WireError, rusqlite::Error, std::io::Error, web_time::SystemTimeError, std::num::TryFromIntError);
impl Classified for SyncError {
    fn failure(&self) -> Option<Failure> {
        Failure::from_error(self)
    }
}

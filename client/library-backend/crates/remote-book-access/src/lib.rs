//! Account-backed book reads and playback authorization shared by native and web.
//! Callers retain ownership of library admission and resource lifetimes.
use account_client::{authenticated_request, AuthenticatedRequestError, RefreshPolicy};
use book_access::{FetchFuture, RemoteFile, RemoteFileError};
use content_address::BookId;
use library_model::LibraryId;
use library_services::account::LibraryAccount;
use operation_failure::OperationError;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::future::Future;
use sync_transport::AssetResponseError;

#[derive(Clone, Serialize, Deserialize)]
pub struct DirectPlayback {
    pub url: String,
    pub expires_in_seconds: u32,
    pub book_id: BookId,
    pub length: u64,
}

impl std::fmt::Debug for DirectPlayback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectPlayback").field("content_hash", &self.book_id).finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct RemoteBookAccess {
    client: Client,
    account: LibraryAccount,
    library: LibraryId,
    source: RemoteFile,
}

impl RemoteBookAccess {
    pub fn new(client: Client, account: LibraryAccount, library: LibraryId, source: RemoteFile) -> Self {
        Self { client, account, library, source }
    }

    pub fn fetch(self) -> impl Fn(u64, usize) -> FetchFuture<'static, Result<Vec<u8>, RemoteFileError>> {
        move |offset, length| {
            let access = self.clone();
            Box::pin(async move { access.read(offset, length).await })
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn batch_fetch(self) -> impl Fn(Vec<(u64, usize)>) -> FetchFuture<'static, Result<Vec<u8>, RemoteFileError>> {
        move |ranges| {
            let access = self.clone();
            Box::pin(async move { access.read_ranges(ranges).await })
        }
    }

    /// Read a logical range batch using the source's supported transport.
    pub async fn read_ranges(&self, ranges: Vec<(u64, usize)>) -> Result<Vec<u8>, RemoteFileError> {
        let Self { client, account, library, source } = self;

        let ranges = ranges.as_slice();
        authenticated_file_request(account, |session| async move {
            let url = sync_transport::blob_endpoint(session.server_url(), library, &source.hash).map_err(|error| RemoteFileError::Failed(OperationError::operation(error)))?;
            book_access::remote_file::fetch_ranges(client, url, source, session.token(), ranges).await
        })
        .await
    }

    pub async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, RemoteFileError> {
        let Self { client, account, library, source } = self;
        authenticated_file_request(account, |session| async move {
            let url = sync_transport::blob_endpoint(session.server_url(), library, &source.hash).map_err(|error| RemoteFileError::Failed(OperationError::operation(error)))?;
            book_access::remote_file::fetch_range(client, url, source, session.token(), offset, length).await
        })
        .await
    }
}

pub async fn direct_audio_source(client: &Client, account: &LibraryAccount, library: LibraryId, hash: BookId) -> Result<DirectPlayback, RemoteFileError> {
    client_platform_runtime::executor::timeout(
        std::time::Duration::from_secs(30),
        authenticated_file_request(account, |session| async move {
            let grant = sync_transport::request_playback_grant(client, session.server_url(), session.token(), &library, &hash).await.map_err(|error| match error {
                AssetResponseError::AuthenticationRequired => RemoteFileError::Unauthorized,
                AssetResponseError::StorageQuotaExceeded => RemoteFileError::status(reqwest::StatusCode::INSUFFICIENT_STORAGE),
                AssetResponseError::Retryable(error) | AssetResponseError::Rejected(error) => file_http_error(error),
                AssetResponseError::Wire(_) => RemoteFileError::Failed("Invalid playback grant".into()),
                AssetResponseError::Url(error) => RemoteFileError::Failed(OperationError::operation(error)),
            })?;
            let ticket = grant.path.strip_prefix("/api/playback/").ok_or("Invalid playback grant path")?;
            if ticket.len() != 64 || !ticket.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')) || grant.length == 0 || grant.expires_in_seconds == 0 {
                return Err("Invalid playback grant".into());
            }
            let url = session.server_url().join(&grant.path).map_err(|_| RemoteFileError::Failed("Invalid playback grant path".into()))?;
            Ok(DirectPlayback { url: url.to_string(), expires_in_seconds: grant.expires_in_seconds, book_id: grant.book_id, length: grant.length })
        }),
    )
    .await
    .map_err(|_| RemoteFileError::Retryable(OperationError::classified(operation_failure::Failure::TimedOut, "Playback authorization timed out")))?
}

fn file_http_error(error: reqwest::Error) -> RemoteFileError {
    match error.status() {
        Some(status) => RemoteFileError::status(status),
        None => RemoteFileError::transport(error),
    }
}

fn file_auth_error(error: library_services::account::AccountSessionError) -> RemoteFileError {
    use library_services::account::AccountSessionError;
    match error {
        AccountSessionError::Changed | AccountSessionError::Authentication(account_client::AuthError::SignInRequired(_)) => RemoteFileError::Unauthorized,
        AccountSessionError::Authentication(account_client::AuthError::Http(error)) => file_http_error(error),
        error => RemoteFileError::Failed(OperationError::operation(error)),
    }
}

async fn authenticated_file_request<T, F: Future<Output = Result<T, RemoteFileError>>>(account: &LibraryAccount, request: impl FnMut(account_client::Session) -> F) -> Result<T, RemoteFileError> {
    account.while_authorized(authenticated_request(account, RefreshPolicy::BeforeRequest, request, |error| matches!(error, RemoteFileError::Unauthorized))).await.map_err(file_auth_error)?.map_err(|error| match error {
        AuthenticatedRequestError::Request(error) => error,
        AuthenticatedRequestError::Session(error) => file_auth_error(error),
        AuthenticatedRequestError::MissingSession => RemoteFileError::Unauthorized,
    })
}

pub async fn describe_remote_file(client: &Client, account: &LibraryAccount, library: LibraryId, hash: BookId) -> Result<(RemoteFile, Vec<u8>), RemoteFileError> {
    authenticated_file_request(account, |session| async move {
        let url = sync_transport::blob_endpoint(session.server_url(), &library, &hash).map_err(|error| RemoteFileError::Failed(OperationError::operation(error)))?;
        book_access::remote_file::describe(client, url, session.token(), hash).await
    })
    .await
}

/// Start ZIP-based books with their directory tail on every host.
pub async fn describe_archive(client: &Client, account: &LibraryAccount, library: LibraryId, hash: BookId) -> Result<(RemoteFile, Vec<u8>), RemoteFileError> {
    authenticated_file_request(account, |session| async move {
        let url = sync_transport::blob_endpoint(session.server_url(), &library, &hash).map_err(|error| RemoteFileError::Failed(OperationError::operation(error)))?;
        book_access::remote_file::describe_tail(client, url, session.token(), hash).await
    })
    .await
}

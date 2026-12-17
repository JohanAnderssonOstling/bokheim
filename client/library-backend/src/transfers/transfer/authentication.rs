//! Library account renewal around a transfer operation, with at most one retry.
use crate::LibraryError;
use crate::library::LibraryResources;
use crate::transfers::error::authentication_required;
use account_client::Session;
use library_services::account::{AccountSessionError, AuthenticatedRequestError, RefreshPolicy, authenticated_request};
use operation_failure::{Classified, Failure};
use std::future::Future;

impl LibraryResources {
    /// Use the selected session for each attempt; renewal stays on its account.
    pub(super) async fn refreshed<T, F, Fut>(&self, operation: F) -> Result<T, LibraryError>
    where
        F: FnMut(Session) -> Fut,
        Fut: Future<Output = Result<T, LibraryError>>,
    {
        authenticated_request(&self.account, RefreshPolicy::BeforeRequest, operation, |error| error.failure() == Some(operation_failure::Failure::SignInRequired)).await.map_err(|error| match error {
            AuthenticatedRequestError::Request(error) => error,
            AuthenticatedRequestError::Session(AccountSessionError::Changed) | AuthenticatedRequestError::MissingSession => authentication_required(),
            AuthenticatedRequestError::Session(error) if error.failure() == Some(Failure::Unauthorized) => authentication_required(),
            AuthenticatedRequestError::Session(error) => LibraryError::from(error),
        })
    }
}

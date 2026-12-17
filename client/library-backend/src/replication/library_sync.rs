use super::error::SyncError;
pub(crate) use super::error::SyncResult;
use crate::library::LibraryResources;
use crate::replication::engine::{PullPolicy, SyncEngine};
pub(crate) use crate::LibraryError;
use library_services::account::{authenticated_request, AuthenticatedRequestError, RefreshPolicy};

impl LibraryResources {
    /// Validates that the current session targets this library's server.
    /// Account switches are non-events, so no binding is stored or cleared.
    pub fn bind_account(&self, server_url: &str) -> Result<(), String> {
        if server_url != self.server_url.as_str() {
            return Err(format!("account belongs to {server_url}, but this library syncs with {}", self.server_url));
        }
        Ok(())
    }

    /// Remote workers adopt the current identity only after management has
    /// confirmed server registration for that account.
    pub async fn remote_ready(&self) -> Result<bool, LibraryError> {
        let Some(session) = self.account.session().await? else {
            return Ok(false);
        };
        self.bind_account(session.server_url().as_str())?;
        Ok(self.database.query(move |database| database.server_library_created()).await?.as_deref() == Some(session.identity().as_str()))
    }

    pub async fn drain_outbox(&self) -> SyncResult<()> {
        self.exchange_sync(PullPolicy::Ignore).await
    }

    pub(crate) async fn synchronize(&self) -> SyncResult<()> {
        self.exchange_sync(PullPolicy::Apply).await
    }

    async fn exchange_sync(&self, pull: PullPolicy) -> SyncResult<()> {
        let _exchange = self.exchange.lock().await;
        let result = authenticated_request(
            &self.account,
            RefreshPolicy::BeforeRequest,
            |session| async move {
                if session.server_url() != &self.server_url {
                    return Err(SyncError::failed("account belongs to another server"));
                }
                let engine = SyncEngine { database: &self.database, http_client: &self.http_client, library_id: self.remote_id, replica_id: self.replica_id, server_url: session.server_url(), access_token: session.token() };
                if pull == PullPolicy::Ignore {
                    engine.drain_outbox().await
                } else {
                    engine.synchronize().await
                }
            },
            |error| matches!(error, SyncError::AuthenticationRequired(_)),
        )
        .await;
        match result {
            Ok(()) => Ok(()),
            Err(AuthenticatedRequestError::MissingSession) => Ok(()),
            Err(AuthenticatedRequestError::Request(error)) => Err(error),
            Err(AuthenticatedRequestError::Session(error)) => Err(SyncError::failed(error)),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "library_sync/tests.rs"]
mod tests;

use super::error::SyncError;
pub(crate) use super::error::SyncResult;
pub(crate) use crate::LibraryError;
use crate::library::LibraryResources;
use crate::replication::engine::{PullPolicy, SyncEngine, SyncOutcome};
use library_services::account::{AuthenticatedRequestError, RefreshPolicy, authenticated_request};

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
        Ok(self.database.run(move |database| database.server_library_created()).await?.as_deref() == Some(session.identity().as_str()))
    }

    pub async fn drain_outbox(&self) -> SyncResult<()> {
        let _exchange = self.exchange.lock().await;
        self.exchange_sync(PullPolicy::Ignore).await.map(|_| ())
    }

    pub(crate) async fn exchange_sync(&self, pull: PullPolicy) -> SyncResult<SyncOutcome> {
        let result = authenticated_request(
            &self.account,
            RefreshPolicy::BeforeRequest,
            |session| async move {
                if session.server_url() != &self.server_url {
                    return Err(SyncError::failed("account belongs to another server"));
                }
                let engine = SyncEngine { database: &self.database, events: &self.events, http_client: &self.http_client, library_id: self.id, replica_id: self.replica_id, server_url: session.server_url(), access_token: session.token() };
                if pull == PullPolicy::Ignore { engine.drain_outbox().await.map(|()| SyncOutcome::default()) } else { engine.synchronize().await }
            },
            |error| matches!(error, SyncError::AuthenticationRequired(_)),
        )
        .await;
        match result {
            Ok(outcome) => Ok(outcome),
            Err(AuthenticatedRequestError::MissingSession) => Ok(SyncOutcome::default()),
            Err(AuthenticatedRequestError::Request(error)) => Err(error),
            Err(AuthenticatedRequestError::Session(error)) => Err(SyncError::failed(error)),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "library_sync/tests.rs"]
mod tests;

//! Account capability injected into library-owned remote workers.

use std::{
    fmt,
    future::Future,
    sync::{Arc, Mutex},
};

use account_client::{AccountSession, AccountStatus, AuthError, Session, SessionAuthority, SessionFuture};
use tokio::sync::watch::Receiver;

pub use account_client::{AccountSessionError, AuthenticatedRequestError, RefreshPolicy, authenticated_request};

#[derive(Clone)]
pub struct LibraryAccount {
    service: AccountSession,
    owner: Option<Arc<Mutex<Option<String>>>>,
}

impl fmt::Debug for LibraryAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("LibraryAccount").finish_non_exhaustive()
    }
}

impl LibraryAccount {
    pub fn new(session: &AccountSession) -> Self {
        Self { service: session.clone(), owner: None }
    }

    /// Management supplies durable ownership when opening or changing a library.
    pub fn with_owner(mut self, owner: Option<String>) -> Self {
        self.owner = Some(Arc::new(Mutex::new(owner)));
        self
    }

    pub fn set_owner(&self, owner: Option<String>) {
        if let Some(current) = &self.owner {
            *current.lock().expect("library account owner") = owner;
        }
    }

    fn authorized_session(&self, session: Option<Session>) -> Result<Option<Session>, AccountSessionError> {
        let owner = self.owner.as_ref().map(|owner| owner.lock().map_err(|_| AccountSessionError::Poisoned)).transpose()?;
        Ok(session.filter(|session| owner.as_ref().is_none_or(|owner| owner.as_deref() == Some(session.identity().as_str()))))
    }

    /// Synchronous access for management transactions already on the storage owner.
    pub fn current(&self) -> Result<Option<Session>, AccountSessionError> {
        self.authorized_session(self.service.current()?)
    }
    pub fn require(&self) -> Result<Session, AccountSessionError> {
        self.current()?.ok_or(AccountSessionError::Authentication(AuthError::SignInRequired("sign in to the account that owns this library to access its server books")))
    }
    /// Usable credentials and library ownership are read from memory.
    pub async fn session(&self) -> Result<Option<Session>, AccountSessionError> {
        self.authorized_session(self.service.session().await?)
    }
    pub async fn require_session(&self) -> Result<Session, AccountSessionError> {
        self.session().await?.ok_or(AccountSessionError::Authentication(AuthError::SignInRequired("sign in to the account that owns this library to access its server books")))
    }
    pub fn subscribe(&self) -> Receiver<u64> {
        self.service.subscribe()
    }
    pub fn subscribe_status(&self) -> Receiver<AccountStatus> {
        self.service.subscribe_status()
    }

    /// Cancel remote work when its account logs out or changes. Same-account
    /// token renewal does not interrupt the operation. Subscribe before checking
    /// access so even a rapid logout/login invalidates the previous operation.
    pub fn while_authorized<F: Future>(&self, operation: F) -> impl Future<Output = Result<F::Output, AccountSessionError>> + use<'_, F> {
        // Account checks retain a handle instead of another full operation slot.
        let operation = Box::pin(operation);
        async move {
            let mut status = self.subscribe_status();
            self.require_session().await?;
            tokio::select! {
                biased;
                _ = status.changed() => Err(AccountSessionError::Changed),
                result = operation => {
                    self.require_session().await?;
                    if status.has_changed().unwrap_or(true) {
                        return Err(AccountSessionError::Changed);
                    }
                    Ok(result)
                },
            }
        }
    }
    pub fn refresh_if_needed(&self) -> SessionFuture<'static, Result<Option<Session>, AccountSessionError>> {
        let account = self.clone();
        Box::pin(async move {
            if account.session().await?.is_none() {
                return Ok(None);
            }
            let session = account.service.refresh_if_needed().await?;
            account.authorized_session(session)
        })
    }
    pub fn refresh_after_unauthorized(&self, token: impl Into<String>) -> SessionFuture<'static, Result<Option<Session>, AccountSessionError>> {
        let account = self.clone();
        let token = token.into();
        Box::pin(async move {
            if account.session().await?.is_none() {
                return Ok(None);
            }
            let session = account.service.refresh_after_unauthorized(&token).await?;
            account.authorized_session(session)
        })
    }
    pub async fn request<T, Fut>(&self, request: impl FnMut(Session) -> Fut) -> Result<T, AccountSessionError>
    where
        Fut: std::future::Future<Output = Result<T, AuthError>>,
    {
        self.while_authorized(account_client::account_request(self, request)).await?
    }
}

impl SessionAuthority for LibraryAccount {
    fn current(&self) -> SessionFuture<'_, Result<Option<Session>, AccountSessionError>> {
        Box::pin(self.session())
    }

    fn refresh_if_needed(&self) -> SessionFuture<'_, Result<Option<Session>, AccountSessionError>> {
        LibraryAccount::refresh_if_needed(self)
    }

    fn refresh_after_unauthorized(&self, token: String) -> SessionFuture<'_, Result<Option<Session>, AccountSessionError>> {
        LibraryAccount::refresh_after_unauthorized(self, token)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use library_registry::LibraryRegistry;

    fn account() -> (tempfile::TempDir, AccountSession) {
        let root = tempfile::tempdir().unwrap();
        let registry = LibraryRegistry::open(root.path().to_string_lossy()).unwrap();
        let server = "https://example.com".parse().unwrap();
        let account = AccountSession::load(registry, server).unwrap();
        let session = Session::try_new("https://example.com".parse().unwrap(), "user".into(), "reader@example.com".into(), "a".repeat(43), i64::MAX - 1, "r".repeat(43), i64::MAX).unwrap();
        account.set(session).unwrap();
        (root, account)
    }

    #[tokio::test]
    async fn pending_refreshes_and_credentials_outlive_account_handles() {
        let (_root, refresh, stale_rejection, credentials) = {
            let (root, session) = account();
            let account = LibraryAccount::new(&session);
            (root, account.refresh_if_needed(), account.refresh_after_unauthorized("b".repeat(43)), account.clone())
        };

        let token = "a".repeat(43);
        assert_eq!(refresh.await.unwrap().unwrap().token(), token);
        assert_eq!(stale_rejection.await.unwrap().unwrap().token(), token);
        assert_eq!(credentials.require_session().await.unwrap().token(), token);
    }

    #[tokio::test]
    async fn library_credentials_do_not_follow_another_account_and_resume_for_the_owner() {
        let (_root, session) = account();
        let library = LibraryAccount::new(&session).with_owner(Some(session.require().unwrap().identity()));
        let credentials = library.clone();
        let mut changes = library.subscribe();
        assert!(credentials.session().await.unwrap().is_some());

        session.take().unwrap();
        assert!(library.current().unwrap().is_none());
        assert!(credentials.session().await.unwrap().is_none());
        let other = Session::try_new("https://example.com".parse().unwrap(), "other".into(), "other@example.com".into(), "b".repeat(43), i64::MAX - 1, "r".repeat(43), i64::MAX).unwrap();
        session.set(other).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        assert!(library.current().unwrap().is_none());
        assert!(credentials.session().await.unwrap().is_none());
        assert!(library.require().is_err());
        assert!(library.refresh_if_needed().await.unwrap().is_none());
        assert!(library.refresh_after_unauthorized("a".repeat(43)).await.unwrap().is_none());
        assert!(library.request(|_| async { Ok(()) }).await.is_err());
        assert_eq!(session.require().unwrap().user_id(), "other", "a library must not sign out the other account");

        let owner = Session::try_new("https://example.com".parse().unwrap(), "user".into(), "reader@example.com".into(), "c".repeat(43), i64::MAX - 1, "r".repeat(43), i64::MAX).unwrap();
        session.set(owner).unwrap();
        assert!(changes.has_changed().unwrap());
        assert_eq!(library.require().unwrap().user_id(), "user");
        assert_eq!(credentials.require_session().await.unwrap().token(), "c".repeat(43));
    }
}

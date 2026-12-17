use operation_failure::{Classified, Failure};
use crate::{AccountStatus, AuthError, Session, Url};
use library_registry::LibraryRegistry;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use tokio::sync::{Mutex, watch};

#[cfg(not(target_arch = "wasm32"))]
pub type SessionFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub type SessionFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

const EXPIRY_SAFETY_WINDOW_SECONDS: i64 = 60;
const REFRESH_WINDOW_SECONDS: i64 = 15 * 60;

#[derive(Debug, Default)]
struct SessionState {
    session: Option<Session>,
    generation: u64,
}

#[derive(Debug)]
pub enum AccountSessionError {
    Authentication(AuthError),
    Persistence(Box<dyn Error + Send + Sync>),
    Poisoned,
    Changed,
    DeletionIdentityMismatch,
}

impl fmt::Display for AccountSessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication(error) => error.fmt(formatter),
            Self::Persistence(error) => error.fmt(formatter),
            Self::Poisoned => formatter.write_str("account session lock is poisoned"),
            Self::Changed => formatter.write_str("account changed while the request was in progress"),
            Self::DeletionIdentityMismatch => formatter.write_str("the signed-in account is not the one being deleted"),
        }
    }
}

impl Error for AccountSessionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Authentication(error) => Some(error),
            Self::Persistence(error) => Some(error.as_ref()),
            Self::Changed | Self::DeletionIdentityMismatch => Some(&Failure::AccountChanged),
            Self::Poisoned => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AccountSession {
    registry: LibraryRegistry,
    server: Url,
    state: Arc<RwLock<SessionState>>,
    refresh: Arc<Mutex<()>>,
    changes: watch::Sender<u64>,
    status: watch::Sender<AccountStatus>,
}

impl AccountSession {
    pub fn load(registry: LibraryRegistry, server: Url) -> Result<Self, AccountSessionError> {
        let mut session =
            registry.read_value("account_session").map_err(AccountSessionError::Persistence)?.map(|bytes| serde_json::from_slice::<Session>(&bytes).map_err(|error| AccountSessionError::Persistence(error.into()))).transpose()?;
        if session.as_ref().is_some_and(|session| !Self::is_usable(session, &server)) {
            registry.remove_value("account_session").map_err(AccountSessionError::Persistence)?;
            session = None;
        }
        let status = watch::channel(AccountStatus::from_session(session.as_ref())).0;
        Ok(Self { registry, server, state: Arc::new(RwLock::new(SessionState { session, generation: 0 })), refresh: Arc::new(Mutex::new(())), changes: watch::channel(0).0, status })
    }

    pub fn server_url(&self) -> &Url {
        &self.server
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Published local identity. Reading it never reloads or refreshes a session.
    pub fn status(&self) -> AccountStatus {
        self.status.borrow().clone()
    }

    /// Observe persisted login, logout, and identity changes. Token renewal for
    /// the same identity leaves this subscription unchanged.
    pub fn subscribe_status(&self) -> watch::Receiver<AccountStatus> {
        self.status.subscribe()
    }

    pub fn current(&self) -> Result<Option<Session>, AccountSessionError> {
        // Reading a usable published session needs no persistence operation.
        let session = self.state.read().map_err(|_| AccountSessionError::Poisoned)?.session.clone();
        if session.as_ref().is_none_or(|session| !Self::is_expired(session)) {
            return Ok(session);
        }
        self.with_storage(|this, state| {
            this.remove_expired(state)?;
            Ok(state.session.clone())
        })
    }

    pub async fn session(&self) -> Result<Option<Session>, AccountSessionError> {
        // Expiry cleanup needs persistence; ordinary reads use published memory.
        {
            let state = self.state.read().map_err(|_| AccountSessionError::Poisoned)?;
            if state.session.as_ref().is_none_or(|session| !Self::is_expired(session)) {
                return Ok(state.session.clone());
            }
        }
        let account = self.clone();
        self.registry.access(move |_| Ok(account.current())).await.map_err(AccountSessionError::Persistence)?
    }

    fn remove_expired(&self, state: &mut SessionState) -> Result<(), AccountSessionError> {
        if state.session.as_ref().is_some_and(Self::is_expired) {
            self.replace(state, None)?;
        }
        Ok(())
    }

    pub fn require(&self) -> Result<Session, AccountSessionError> {
        self.current()?.ok_or(AccountSessionError::Authentication(AuthError::SignInRequired("not signed in")))
    }

    pub fn set(&self, session: Session) -> Result<(), AccountSessionError> {
        self.with_storage(move |this, state| this.replace(state, Some(session)))
    }

    pub fn take(&self) -> Result<Option<Session>, AccountSessionError> {
        self.with_storage(|this, state| {
            let previous = state.session.clone();
            this.replace(state, None)?;
            Ok(previous)
        })
    }

    /// A completed deletion must not clear a different account signed in
    /// while the server request was in flight.
    pub fn clear_user(&self, user_id: &str) -> Result<(), AccountSessionError> {
        self.with_storage(|this, state| {
            if state.session.as_ref().is_some_and(|session| session.user_id() == user_id) {
                this.replace(state, None)?;
            }
            Ok(())
        })
    }

    fn with_storage<T>(&self, operation: impl FnOnce(&Self, &mut SessionState) -> Result<T, AccountSessionError>) -> Result<T, AccountSessionError> {
        let mut state = self.state.write().map_err(|_| AccountSessionError::Poisoned)?;
        operation(self, &mut state)
    }

    async fn with_storage_async<T: Send + 'static>(&self, operation: impl FnOnce(&Self, &mut SessionState) -> Result<T, AccountSessionError> + Send + 'static) -> Result<T, AccountSessionError> {
        let this = self.clone();
        self.registry.access(move |_| Ok(this.with_storage(operation))).await.map_err(AccountSessionError::Persistence)?
    }

    /// Called on the storage owner: persistence completes before publishing
    /// credentials, without holding this lock while waiting on another worker.
    fn replace(&self, state: &mut SessionState, session: Option<Session>) -> Result<(), AccountSessionError> {
        let identity_changed = match (&state.session, &session) {
            (Some(previous), Some(next)) => previous.server_url() != next.server_url() || previous.user_id() != next.user_id(),
            (None, None) => false,
            _ => true,
        };
        if let Some(session) = &session {
            if !Self::is_usable(session, &self.server) {
                return Err(AccountSessionError::Authentication(AuthError::InvalidData("cannot adopt an expired session or a session from another server".to_owned())));
            }
            let bytes = serde_json::to_vec_pretty(session).map_err(|error| AccountSessionError::Persistence(error.into()))?;
            self.registry.write_value("account_session", &bytes).map_err(AccountSessionError::Persistence)?;
        } else {
            self.registry.remove_value("account_session").map_err(AccountSessionError::Persistence)?;
        }
        state.session = session;
        state.generation += 1;
        let status = AccountStatus::from_session(state.session.as_ref());
        let status_changed = identity_changed || *self.status.borrow() != status;
        if status_changed {
            self.status.send_replace(status);
        }
        self.changes.send_replace(state.generation);
        Ok(())
    }

    pub async fn refresh_if_needed(&self) -> Result<Option<Session>, AccountSessionError> {
        self.refresh(None).await
    }

    pub async fn refresh_after_unauthorized(&self, rejected_token: &str) -> Result<Option<Session>, AccountSessionError> {
        self.refresh(Some(rejected_token)).await
    }

    async fn refresh(&self, rejected_token: Option<&str>) -> Result<Option<Session>, AccountSessionError> {
        self.refresh_using(rejected_token, |session| async move { crate::refresh_session(&session).await }).await
    }

    async fn refresh_using<F, Fut>(&self, rejected_token: Option<&str>, refresh: F) -> Result<Option<Session>, AccountSessionError>
    where
        F: FnOnce(Session) -> Fut,
        Fut: Future<Output = Result<Session, AuthError>>,
    {
        let _guard = self.refresh.lock().await;
        let Some((session, generation)) = self
            .with_storage_async(|this, state| {
                this.remove_expired(state)?;
                Ok(state.session.clone().map(|session| (session, state.generation)))
            })
            .await?
        else {
            return Ok(None);
        };
        if rejected_token.is_some_and(|token| token != session.token()) || (rejected_token.is_none() && !session.expires_within(REFRESH_WINDOW_SECONDS)) {
            return Ok(Some(session));
        }
        let result = refresh(session).await.map(Some);
        self.finish_refresh(generation, result).await
    }

    async fn finish_refresh(&self, generation: u64, result: Result<Option<Session>, AuthError>) -> Result<Option<Session>, AccountSessionError> {
        self.with_storage_async(move |this, state| {
            this.remove_expired(state)?;
            // Neither a delayed success nor a rejection may modify a newer login/logout.
            if state.generation != generation {
                return Err(AccountSessionError::Changed);
            }
            match result {
                Ok(session) => this.replace(state, session)?,
                Err(error) => {
                    if error.is_unauthorized() || matches!(error, AuthError::InvalidData(_) | AuthError::SignInRequired(_) | AuthError::Wire(_)) {
                        this.replace(state, None)?;
                    }
                    return Err(AccountSessionError::Authentication(error));
                }
            }
            Ok(state.session.clone())
        })
        .await
    }

    pub async fn request<T, Fut>(&self, request: impl FnMut(Session) -> Fut) -> Result<T, AccountSessionError>
    where
        Fut: Future<Output = Result<T, AuthError>>,
    {
        crate::account_request(self, request).await
    }

    fn is_usable(session: &Session, server: &Url) -> bool {
        session.server_url() == server && !Self::is_expired(session)
    }

    fn is_expired(session: &Session) -> bool {
        session.refresh_expires_within(EXPIRY_SAFETY_WINDOW_SECONDS)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn session(token: char) -> Session {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        Session::try_new("https://example.com".parse().unwrap(), "user".into(), "reader@example.com".into(), token.to_string().repeat(43), now + 120, "r".repeat(43), now + 3600).unwrap()
    }

    #[test]
    fn completed_deletion_clears_only_the_deleted_users_credentials() {
        let root = tempfile::tempdir().unwrap();
        let persistence = LibraryRegistry::open(root.path().to_string_lossy()).unwrap();
        let account = AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap();
        account.set(session('a')).unwrap();
        account.clear_user("previous-user").unwrap();
        assert!(account.current().unwrap().is_some(), "a newer account must stay signed in");
        assert!(AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap().current().unwrap().is_some());
        account.clear_user("user").unwrap();
        assert!(account.current().unwrap().is_none());
        assert!(AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap().current().unwrap().is_none());
        account.clear_user("user").unwrap();
    }

    #[tokio::test]
    async fn rejected_current_token_refreshes_early_but_stale_rejections_reuse_the_session() {
        let root = tempfile::tempdir().unwrap();
        let persistence = LibraryRegistry::open(root.path().to_string_lossy()).unwrap();
        let account = AccountSession::load(persistence, "https://example.com".parse().unwrap()).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        let initial = Session::try_new("https://example.com".parse().unwrap(), "user".into(), "reader@example.com".into(), "a".repeat(43), now + 3600, "r".repeat(43), now + 7200).unwrap();
        let rejected_token = initial.token().to_owned();
        account.set(initial).unwrap();
        account.refresh_using(None, |_| async { panic!("a fresh session needs no scheduled refresh") }).await.unwrap();
        let refreshed = account.refresh_using(Some(&rejected_token), |_| async { Ok(session('b')) }).await.unwrap().unwrap();
        assert_eq!(refreshed.token(), session('b').token());
        let reused = account.refresh_using(Some(&rejected_token), |_| async { panic!("a stale rejection must reuse the newer token") }).await.unwrap().unwrap();
        assert_eq!(reused.token(), refreshed.token());
    }

    #[tokio::test]
    async fn delayed_refresh_cannot_restore_logout_or_overwrite_login() {
        for replacement in [None, Some(session('c'))] {
            for rejected in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let persistence = LibraryRegistry::open(root.path().to_string_lossy()).unwrap();
                let account = AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap();
                account.set(session('a')).unwrap();
                let credentials = account.clone();
                let (started_tx, started_rx) = tokio::sync::oneshot::channel();
                let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
                let refresh = account.refresh_using(None, |_| async move {
                    started_tx.send(()).unwrap();
                    resume_rx.await.unwrap();
                    if rejected {
                        Err(AuthError::InvalidData("refresh rejected".into()))
                    } else {
                        Ok(session('b'))
                    }
                });
                let supersede = async {
                    started_rx.await.unwrap();
                    account.take().unwrap();
                    if let Some(replacement) = replacement.clone() {
                        account.set(replacement).unwrap();
                    }
                    resume_tx.send(()).unwrap();
                };
                let (result, ()) = tokio::join!(refresh, supersede);
                let expected = replacement.as_ref().map(|session| session.token().to_owned());
                assert!(matches!(result, Err(AccountSessionError::Changed)));
                assert_eq!(account.current().unwrap().map(|session| session.token().to_owned()), expected);
                assert_eq!(AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap().current().unwrap().map(|session| session.token().to_owned()), expected);
                assert_eq!(credentials.current().unwrap().map(|credentials| credentials.token().to_owned()), expected);
            }
        }
    }

    #[tokio::test]
    async fn refresh_publishes_to_existing_credentials_readers_and_persistence() {
        let root = tempfile::tempdir().unwrap();
        let persistence = LibraryRegistry::open(root.path().to_string_lossy()).unwrap();
        let account = AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap();
        let credentials = account.clone();
        account.set(session('a')).unwrap();
        account.refresh_using(None, |_| async { Ok(session('b')) }).await.unwrap();
        assert_eq!(credentials.current().unwrap().unwrap().token(), session('b').token());
        assert_eq!(AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap().current().unwrap().unwrap().token(), session('b').token());
        account.refresh_using(None, |_| async { Err(AuthError::InvalidData("revoked".into())) }).await.unwrap_err();
        assert!(account.current().unwrap().is_none());
        assert!(AccountSession::load(persistence.clone(), "https://example.com".parse().unwrap()).unwrap().current().unwrap().is_none());
        assert!(credentials.current().unwrap().is_none());
    }
}

impl Classified for AccountSessionError {
    fn failure(&self) -> Option<Failure> { Failure::from_error(self) }
}

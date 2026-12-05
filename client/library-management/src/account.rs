//! Account commands coordinated with library access for native and browser hosts.
mod client;
mod model;
mod notifications;
mod overview;
use crate::ManagementError;
use crate::executor::{self, BoxedBackendFuture, timeout};
use crate::management::{LibraryService, LocalLibraryStorageUsage};
pub use account_client::AccountStatus;
pub use client::{AccountUpdates, Client, OverviewUpdates};
use library_services::account::LibraryAccount;
pub use model::{AccountSnapshot, ServerBookStorageUsage, ServerLibraryStorageUsage};
pub use overview::{AccountOperation, AccountOverview, CloudStorageBlocker, LibraryDetails};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::watch;

pub use account_client::AccountSession;

pub struct Service {
    account: AccountSession,
    libraries: Arc<LibraryService>,
    overview: overview::Overview,
    command_lock: tokio::sync::Mutex<()>,
}

impl Service {
    pub fn new(account: AccountSession, libraries: Arc<LibraryService>) -> Arc<Self> {
        let status = account.status();
        Arc::new(Self { account, libraries, overview: overview::Overview::new(status), command_lock: tokio::sync::Mutex::new(()) })
    }

    pub fn background(self: &Arc<Self>) -> BoxedBackendFuture<'static, ()> {
        let maintenance = background(&self.libraries, LibraryAccount::new(&self.account));
        let overview = overview::run(self);
        Box::pin(async move {
            tokio::join!(maintenance, overview);
        })
    }
    pub fn subscribe_status(&self) -> watch::Receiver<AccountStatus> {
        self.account.subscribe_status()
    }
    pub fn account_status(&self) -> AccountStatus {
        self.account.status()
    }

    pub async fn login(&self, email: &str, password: &str) -> Result<(), ManagementError> {
        let change = self.account.prepare_login(email, password).await?;
        self.libraries.apply_account_change(change).await.map(|_| ())
    }

    pub async fn verify_email(&self, email: &str, pin: &str, password: &str) -> Result<(), ManagementError> {
        let change = self.account.prepare_verification(email, pin, password).await?;
        self.libraries.apply_account_change(change).await.map(|_| ())
    }

    pub async fn logout(&self) -> Result<(), ManagementError> {
        let session = self.libraries.apply_account_change(self.account.prepare_logout()).await?;
        if let Some(session) = session {
            // Revoke only the captured session without delaying a subsequent login.
            executor::spawn_detached(async move {
                match timeout(Duration::from_secs(8), account_client::logout(&session)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => log::warn!("Failed to notify server about logout: {error}"),
                    Err(_) => log::warn!("Server logout notification timed out"),
                }
            });
        }
        Ok(())
    }

    pub async fn delete_account(&self, email: &str, password: &str) -> Result<(), ManagementError> {
        let change = self.account.prepare_deletion(email, password).await?;
        self.libraries.apply_account_change(change).await.map(|_| ())
    }

    pub async fn account_details(&self) -> (Result<AccountSnapshot, ManagementError>, Result<Vec<LocalLibraryStorageUsage>, ManagementError>) {
        let account = self.account_status();
        let (remote, usage) = tokio::join!(
            async {
                if account.signed_in() {
                    let remote = self.libraries.read_remote_account_details().await?;
                    Ok::<_, ManagementError>((remote.state, Some(remote.storage_usage), Some(remote.server_storage_usage), remote.server_book_storage_usage))
                } else {
                    Ok((self.libraries.library_list_state(None, None).await?, None, None, None))
                }
            },
            self.libraries.storage_usage()
        );
        let pending_cloud_bytes = if account.signed_in() { usage.as_ref().ok().and_then(|(_, pending)| *pending) } else { None };
        let snapshot = remote.map(|(state, storage_usage, server_storage_usage, server_book_storage_usage)| AccountSnapshot {
            account,
            storage_usage,
            pending_cloud_bytes,
            sync_statuses: state.sync_statuses,
            server_storage_usage,
            server_book_storage_usage,
        });
        (snapshot, usage.map(|(usage, _)| usage))
    }
}

fn background(libraries: &Arc<LibraryService>, account: LibraryAccount) -> BoxedBackendFuture<'static, ()> {
    let state = Arc::downgrade(libraries);
    let (wake, requests) = watch::channel(());
    let interest = libraries.config.notification_interest.clone();
    let runtime_state = state.clone();
    Box::pin(async move {
        tokio::join!(notifications::run(account, wake, interest, runtime_state), run_remote_requests(state, requests));
    })
}

async fn run_remote_requests(state: Weak<LibraryService>, mut requests: watch::Receiver<()>) {
    while requests.changed().await.is_ok() {
        let Some(backend) = state.upgrade() else { return };
        backend.synchronize_account().await;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod maintenance_tests;

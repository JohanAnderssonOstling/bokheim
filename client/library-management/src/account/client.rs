use super::{AccountOperation, AccountOverview, AccountSnapshot, AccountStatus, Service};
use crate::executor::{self, BackendFuture, BackendSend};
use crate::{ManagementError, LibraryId};
use account_client::api_server_url;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::watch::{self, error::RecvError};

/// Keeps the account service alive while its UI observes a snapshot.
pub struct AccountUpdates<T = AccountStatus> {
    changes: watch::Receiver<T>,
    _client: Client,
}

impl<T: Clone> AccountUpdates<T> {
    pub fn current(&mut self) -> T {
        self.changes.borrow_and_update().clone()
    }
    pub async fn changed(&mut self) -> Result<T, RecvError> {
        self.changes.changed().await?;
        Ok(self.current())
    }
}

/// Keeping this subscription alive enables detailed account loading.
pub type OverviewUpdates = AccountUpdates<AccountOverview>;

#[derive(Clone)]
pub struct Client {
    service: Arc<Service>,
    _host: Arc<dyn Send + Sync>,
}
impl Client {
    pub fn local(service: Arc<Service>, host: Arc<dyn Send + Sync>) -> Self {
        Self { service, _host: host }
    }
    pub fn subscribe_status(&self) -> AccountUpdates {
        AccountUpdates { changes: self.service.subscribe_status(), _client: self.clone() }
    }
    pub fn overview(&self) -> AccountOverview {
        self.service.overview.state.borrow().clone()
    }
    pub fn subscribe_overview(&self) -> OverviewUpdates {
        let updates = OverviewUpdates { changes: self.service.overview.state.subscribe(), _client: self.clone() };
        self.refresh();
        updates
    }
    pub fn refresh(&self) {
        self.service.overview.refresh();
    }

    /// The service owns accepted work even if the caller drops its reply future.
    async fn owned(&self, operation: impl BackendFuture<Result<(), ManagementError>>) -> Result<(), ManagementError> {
        executor::submit(self.clone(), operation).await.map_err(|_| ManagementError::from("account service stopped before the operation completed"))?
    }

    async fn change<F: Future<Output = Result<(), ManagementError>> + BackendSend + 'static>(&self, kind: AccountOperation, operation: impl FnOnce(Arc<Service>) -> F + BackendSend + 'static) -> Result<(), ManagementError> {
        let service = self.service.clone();
        self.owned(async move {
            let _command = service.command_lock.lock().await;
            service.overview.state.send_modify(|state| {
                state.operation = Some(kind);
                state.snapshot = Arc::new(AccountSnapshot::empty(state.snapshot.account.clone()));
                state.local_storage_usage.clear();
                state.error = None;
            });
            service.overview.refresh();
            let result = operation(service.clone()).await;
            service.overview.state.send_modify(|state| state.operation = None);
            service.overview.refresh();
            result
        })
        .await
    }

    pub async fn login(&self, email: String, password: String) -> Result<(), ManagementError> {
        self.change(AccountOperation::Login, move |service| async move { service.login(&email, &password).await }).await
    }
    pub async fn verify_email(&self, email: String, pin: String, password: String) -> Result<(), ManagementError> {
        self.change(AccountOperation::VerifyEmail, move |service| async move { service.verify_email(&email, &pin, &password).await }).await
    }
    pub async fn logout(&self) -> Result<(), ManagementError> {
        self.change(AccountOperation::Logout, |service| async move { service.logout().await }).await
    }
    pub async fn delete_account(&self, email: String, password: String) -> Result<(), ManagementError> {
        self.change(AccountOperation::DeleteAccount, move |service| async move { service.delete_account(&email, &password).await }).await
    }

    pub async fn register(&self, email: String, password: String) -> Result<(), ManagementError> {
        self.owned(async move { account_client::request_public_registration(&api_server_url(), &email, &password).await.map_err(ManagementError::from) }).await
    }
    pub async fn resend_verification(&self, email: String) -> Result<(), ManagementError> {
        self.owned(async move { account_client::resend_verification(&api_server_url(), &email).await.map_err(ManagementError::from) }).await
    }
    pub async fn request_password_reset(&self, email: String) -> Result<(), ManagementError> {
        self.owned(async move { account_client::request_password_reset(&api_server_url(), &email).await.map_err(ManagementError::from) }).await
    }
    pub async fn reset_password(&self, token: String, password: String) -> Result<(), ManagementError> {
        self.owned(async move { account_client::reset_password(&api_server_url(), &token, &password).await.map_err(ManagementError::from) }).await
    }
    pub async fn set_library_asset_storage(&self, library_id: LibraryId, enabled: bool) -> Result<(), ManagementError> {
        let service = self.service.clone();
        self.owned(async move {
            let mut accepted = false;
            service.overview.state.send_if_modified(|state| {
                accepted = state.asset_storage_pending.insert(library_id);
                accepted
            });
            if !accepted {
                return Err(ManagementError::from("cloud storage is already being changed for this library"));
            }
            let result = service.libraries.set_library_asset_storage(library_id, enabled).await;
            service.overview.state.send_modify(|state| {
                state.asset_storage_pending.remove(&library_id);
            });
            service.overview.refresh();
            result
        })
        .await
    }
}

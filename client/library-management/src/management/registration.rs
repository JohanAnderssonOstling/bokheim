//! Server registration uses the registry's current name, ownership, and policy.
use super::LibraryService;
use crate::{LibraryId, ManagementError};
use account_client::{AuthError, create_library_with_storage};
use std::sync::Arc;

impl LibraryService {
    /// Register directly in open/create and in the next sync after a failure.
    pub(crate) async fn ensure_remote_library(self: &Arc<Self>, id: LibraryId) -> Result<(), ManagementError> {
        let prepared = self
            .run(move |this| {
                let entry = this.entry_on_storage(&id)?;
                if this.config.registry.device_only(&id)? {
                    return Ok(None);
                }
                let identity = this.config.account.require()?.identity();
                let storage = this.config.registry.storage(&id)?;
                Ok(Some((this.handle(&id)?, identity, entry.library_name().to_owned(), storage)))
            })
            .await?;
        let Some((handle, identity, name, storage)) = prepared else { return Ok(()) };
        if handle.remote_registration_identity().await?.as_deref() == Some(identity.as_str()) {
            return Ok(());
        }
        let registration = self.config.account.request(|session| {
            let matches = session.identity() == identity;
            let name = name.clone();
            let storage = storage.clone();
            Box::pin(async move {
                if !matches {
                    return Err(AuthError::SignInRequired("the account changed during library registration"));
                }
                self.check_library_account(&id, &session).await?;
                create_library_with_storage(&session, id, name, storage).await.map(|_| ())
            })
        });
        tokio::select! {
            biased;
            _ = handle.closed() => return Err(ManagementError::from("library was retired during registration")),
            result = registration => result?,
        }
        handle.mark_remote_registered(identity).await.map_err(ManagementError::from)
    }
}

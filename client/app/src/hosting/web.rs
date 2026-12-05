//! One page and a shared-memory event-loop owner, using the UI's Wasm bundle.
use crate::{
    AppClient, AppStartupState, StartupError,
    app::{AppBackend, AppDataLocation},
};
use client_platform_runtime::web::start_storage;

impl AppClient {
    pub async fn connect_web(asset_base: &str) -> Result<(Self, AppStartupState), StartupError> {
        let (reply, ready) = tokio::sync::oneshot::channel();
        start_storage(asset_base, "web_gpui.js", move |initialized| async move {
            let (stopped, shutdown) = tokio::sync::oneshot::channel();
            let outcome = async {
                initialized?;
                crate::web::initialize_reference_data().await?;
                let context = crate::app::BackendContext::initialize(AppDataLocation::PlatformLocal("bokheim".to_owned())).await?;
                let backend = AppBackend::new(context).await?;
                let startup = backend.startup_state().await?;
                Ok((super::client(backend, Some(stopped)), startup))
            }
            .await;
            let backend = outcome.as_ref().ok().map(|(client, _)| client.clone());
            if reply.send(outcome).is_ok() {
                if let Some(client) = backend {
                    client.start_background();
                }
                let _ = shutdown.await;
            }
        })
        .await?;
        crate::executor::timeout(std::time::Duration::from_secs(120), ready)
            .await
            .map_err(|_| StartupError::from(operation_failure::OperationError::classified(operation_failure::Failure::TimedOut, "The storage worker did not finish starting")))?
            .map_err(|_| StartupError::from("The storage worker stopped during startup"))?
    }
}

//! Native startup and host lifetime; foreground calls use domain clients.
use crate::app::AppBackend;
use crate::executor;
use crate::{AppClient, AppStartupState, StartupError};
impl AppClient {
    /// Assemble startup clients before opening library files in the background.
    pub fn start_native(launch: crate::api::BackendLaunch) -> Result<(Self, AppStartupState), StartupError> {
        let backend_context = launch.into_context()?;
        let backend = executor::block_on(AppBackend::new(backend_context))?;
        let startup = executor::block_on(backend.startup_state())?;
        Ok((super::client(backend, None), startup))
    }
}

#[cfg(test)]
#[path = "../../tests/hosting/native/ordering_tests.rs"]
mod ordering_tests;

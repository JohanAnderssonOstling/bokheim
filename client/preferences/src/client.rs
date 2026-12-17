//! Direct preference access, shared by windows using the same storage root.
use crate::{BrowsingPreferencePatch, BrowsingPreferences, PreferenceStore, ReaderPreferencePatch, ReaderPreferences};
use client_platform_runtime::executor;
use std::{io, sync::Arc};

#[derive(Clone)]
pub struct Client {
    pub(super) store: Arc<PreferenceStore>,
    _host: Arc<dyn Send + Sync>,
}

impl Client {
    pub fn local(store: Arc<PreferenceStore>, host: impl Send + Sync + 'static) -> Self {
        Self { store, _host: Arc::new(host) }
    }

    pub async fn update_reader(&self, patches: Vec<ReaderPreferencePatch>) -> io::Result<ReaderPreferences> {
        if patches.is_empty() {
            return Ok(self.store.reader());
        }
        executor::with_io_context(self.store.update_reader(patches)).await
    }

    pub async fn update_browsing(&self, patch: BrowsingPreferencePatch) -> io::Result<BrowsingPreferences> {
        executor::with_io_context(self.store.update_browsing(patch)).await
    }

    pub fn default_annotation_export_folder(&self) -> io::Result<Option<String>> {
        if let Some(folder) = self.store.annotation_export_folder() {
            return Ok(Some(folder));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let documents = dirs::document_dir().or_else(|| dirs::home_dir().map(|home| home.join("Documents"))).ok_or_else(|| io::Error::other("could not locate the Documents directory"))?;
            Ok(Some(documents.join("Bokheim annotations").to_string_lossy().into_owned()))
        }
        #[cfg(target_arch = "wasm32")]
        Ok(None)
    }
}

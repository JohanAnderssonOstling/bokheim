//! Device-local preference documents using the shared native/OPFS file layer.
use crate::{BrowsingPreferencePatch, BrowsingPreferences, ReaderPreferencePatch, ReaderPreferences};
use client_platform_runtime::file_storage as files;
use serde::{de::DeserializeOwned, Serialize};
use std::collections::HashMap;
use std::io::{self, Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use tokio::sync::Mutex as AsyncMutex;

const READER: &str = "reader.json";
const BROWSING: &str = "browsing.json";
const EXPORT_FOLDER: &str = "annotation-export-folder.json";

static STORES: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<PreferenceStore>>>> = std::sync::LazyLock::new(Default::default);

#[derive(Clone, Debug)]
struct Snapshot {
    reader: ReaderPreferences,
    browsing: BrowsingPreferences,
    export_folder: Option<String>,
}

/// Windows and browser workers share one store for each storage root.
#[derive(Debug)]
pub struct PreferenceStore {
    root: PathBuf,
    snapshot: Mutex<Snapshot>,
    writes: Arc<AsyncMutex<()>>,
}

fn decode<T: DeserializeOwned + Default>(bytes: Option<Vec<u8>>) -> io::Result<T> {
    bytes.map(|bytes| serde_json::from_slice(&bytes).map_err(|error| Error::new(ErrorKind::InvalidData, error))).transpose().map(|value| value.unwrap_or_default())
}

fn recoverable<T: DeserializeOwned + Default>(bytes: Option<Vec<u8>>, name: &str) -> io::Result<T> {
    match decode(bytes) {
        Err(error) if error.kind() == ErrorKind::InvalidData => {
            log::warn!("discarding unreadable {name} preferences: {error}");
            Ok(T::default())
        }
        result => result,
    }
}

impl PreferenceStore {
    pub fn storage_root(&self) -> &Path {
        &self.root
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(root: PathBuf) -> io::Result<Arc<Self>> {
        let mut stores = STORES.lock().unwrap_or_else(PoisonError::into_inner);
        stores.retain(|_, store| store.strong_count() > 0);
        if let Some(store) = stores.get(&root).and_then(Weak::upgrade) {
            return Ok(store);
        }
        let reader = decode(files::read_sync(&root.join(READER))?)?;
        let browsing = recoverable(files::read_sync(&root.join(BROWSING))?, "browsing")?;
        let export_folder = recoverable(files::read_sync(&root.join(EXPORT_FOLDER))?, "annotation export")?;
        let store = Arc::new(Self::new(root.clone(), Snapshot { reader, browsing, export_folder }));
        stores.insert(root, Arc::downgrade(&store));
        Ok(store)
    }

    #[cfg(target_arch = "wasm32")]
    pub async fn open(root: PathBuf) -> io::Result<Arc<Self>> {
        if let Some(store) = STORES.lock().unwrap_or_else(PoisonError::into_inner).get(&root).and_then(Weak::upgrade) {
            return Ok(store);
        }
        let reader = decode(files::read(&root.join(READER)).await?)?;
        let browsing = recoverable(files::read(&root.join(BROWSING)).await?, "browsing")?;
        let export_folder = recoverable(files::read(&root.join(EXPORT_FOLDER)).await?, "annotation export")?;
        let mut stores = STORES.lock().unwrap_or_else(PoisonError::into_inner);
        stores.retain(|_, store| store.strong_count() > 0);
        if let Some(store) = stores.get(&root).and_then(Weak::upgrade) {
            return Ok(store);
        }
        let store = Arc::new(Self::new(root.clone(), Snapshot { reader, browsing, export_folder }));
        stores.insert(root, Arc::downgrade(&store));
        Ok(store)
    }

    fn new(root: PathBuf, snapshot: Snapshot) -> Self {
        Self { root, snapshot: Mutex::new(snapshot), writes: Arc::new(AsyncMutex::new(())) }
    }

    pub fn reader(&self) -> ReaderPreferences {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner).reader.clone()
    }

    pub fn browsing(&self) -> BrowsingPreferences {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner).browsing.clone()
    }

    pub fn annotation_export_folder(&self) -> Option<String> {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner).export_folder.clone()
    }

    /// A write retains its admission until persistence and publication finish,
    /// even if its caller stops awaiting it.
    async fn update<T: Serialize + Send + 'static>(self: &Arc<Self>, name: &'static str, change: impl FnOnce(&mut Snapshot) -> io::Result<T> + Send + 'static) -> io::Result<T> {
        let permit = self.writes.clone().lock_owned().await;
        let store = self.clone();
        let prepare = move || {
            let mut snapshot = store.snapshot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let value = change(&mut snapshot)?;
            let bytes = serde_json::to_vec_pretty(&value).map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
            Ok::<_, io::Error>((store, snapshot, value, bytes, permit))
        };
        #[cfg(not(target_arch = "wasm32"))]
        return client_platform_runtime::executor::run_blocking(move || {
            let (store, snapshot, value, bytes, _permit) = prepare()?;
            files::write_atomic_sync(&store.root.join(name), &bytes)?;
            *store.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
            Ok(value)
        })
        .await
        .map_err(io::Error::other)?;
        #[cfg(target_arch = "wasm32")]
        client_platform_runtime::executor::storage_call(move || async move {
            let (store, snapshot, value, bytes, _permit) = prepare()?;
            files::write_atomic(&store.root.join(name), bytes).await?;
            *store.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
            Ok(value)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn update_reader(self: &Arc<Self>, patches: Vec<ReaderPreferencePatch>) -> io::Result<ReaderPreferences> {
        self.update(READER, move |snapshot| {
            for patch in patches {
                patch.apply(&mut snapshot.reader)?;
            }
            Ok(snapshot.reader.clone())
        })
        .await
    }

    pub(crate) async fn update_browsing(self: &Arc<Self>, patch: BrowsingPreferencePatch) -> io::Result<BrowsingPreferences> {
        self.update(BROWSING, move |snapshot| {
            patch.apply(&mut snapshot.browsing)?;
            Ok(snapshot.browsing.clone())
        })
        .await
    }
}

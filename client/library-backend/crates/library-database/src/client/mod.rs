//! Foreground database calls and admitted background batches.
use crate::{Database, DatabaseError};
use client_platform_runtime::executor;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{Semaphore, oneshot};

#[derive(Clone)]
pub struct DatabaseClient {
    owner: Arc<DatabaseOwner>,
    admission: Arc<Semaphore>,
    path: Arc<Path>,
}

struct DatabaseOwner {
    database: Mutex<Option<Database>>,
    #[cfg(not(target_arch = "wasm32"))]
    foreground: Mutex<Option<Database>>,
}

impl Drop for DatabaseOwner {
    fn drop(&mut self) {
        let database = self.database.get_mut().unwrap_or_else(PoisonError::into_inner).take();
        #[cfg(not(target_arch = "wasm32"))]
        let foreground = self.foreground.get_mut().unwrap_or_else(PoisonError::into_inner).take();
        executor::storage_cleanup(move || {
            drop(database);
            #[cfg(not(target_arch = "wasm32"))]
            drop(foreground);
        });
    }
}

impl std::fmt::Debug for DatabaseClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("DatabaseClient").field("path", &self.path).finish_non_exhaustive()
    }
}

fn execute<T>(database: &Option<Database>, operation: impl FnOnce(&Database) -> Result<T, DatabaseError>) -> Result<T, DatabaseError> {
    // Roll back transactions on unwind before allowing another operation.
    catch_unwind(AssertUnwindSafe(|| operation(database.as_ref().expect("database connection is open")))).unwrap_or_else(|_| Err(DatabaseError::from("database operation panicked")))
}

// Submit immediately so foreground browser commands also run when their
// result future is dropped. Background work may skip a closed receiver.
fn dispatch<T: Send + 'static>(operation: impl FnOnce() -> Result<T, DatabaseError> + Send + 'static, cancel_if_closed: bool) -> impl Future<Output = Result<T, DatabaseError>> + Send {
    let (reply, result) = oneshot::channel();
    let submitted = executor::dispatch_storage(move || {
        if !cancel_if_closed || !reply.is_closed() {
            let _ = reply.send(operation());
        }
    });
    async move {
        submitted?;
        result.await?
    }
}

impl DatabaseClient {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, DatabaseError> {
        let path = path.as_ref().to_owned();
        dispatch(move || {
            let database = Database::open(&path)?;
            #[cfg(not(target_arch = "wasm32"))]
            let foreground = {
                let database = Database::open(&path)?;
                database.connection.busy_timeout(std::time::Duration::ZERO)?;
                database
            };
            Ok(Self {
                owner: Arc::new(DatabaseOwner {
                    database: Mutex::new(Some(database)),
                    #[cfg(not(target_arch = "wasm32"))]
                    foreground: Mutex::new(Some(foreground)),
                }),
                admission: Arc::new(Semaphore::new(1)),
                path: path.into(),
            })
        }, true).await
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Short foreground calls execute immediately on native callers, without
    /// waiting for the background connection or SQLite locks. Browser calls
    /// are submitted immediately to their storage event loop. The returned
    /// future only receives the result; dropping it never cancels the call.
    pub fn local<T, F>(&self, operation: F) -> impl Future<Output = Result<T, DatabaseError>> + Send + 'static + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&Database) -> Result<T, DatabaseError> + Send + 'static,
    {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let result = self
                .owner
                .foreground
                .try_lock()
                .map_err(|_| DatabaseError::from("foreground database is busy"))
                .and_then(|database| execute(&database, operation));
            std::future::ready(result)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let owner = self.owner.clone();
            dispatch(move || execute(&owner.database.lock().unwrap_or_else(PoisonError::into_inner), operation), false)
        }
    }

    /// Larger batches wait for FIFO admission before occupying a storage worker.
    pub async fn run<T: Send + 'static>(&self, operation: impl FnOnce(&Database) -> Result<T, DatabaseError> + Send + 'static) -> Result<T, DatabaseError> {
        let permit = self.admission.clone().acquire_owned().await?;
        let owner = self.owner.clone();
        dispatch(move || {
            let _permit = permit;
            execute(&owner.database.lock().unwrap_or_else(PoisonError::into_inner), operation)
        }, true).await
    }
}

//! Integration API for launchers, browser workers, and host probes.
//! Views use the clients and result types at the crate root instead.

#[cfg(not(target_arch = "wasm32"))]
pub use crate::api::BackendLaunch;
#[cfg(not(target_arch = "wasm32"))]
pub use library_registry::LIBRARY_MANIFEST_FILENAME;

/// Browser worker startup, ports, and transport integration.
#[cfg(target_arch = "wasm32")]
pub mod web {
    pub use crate::web::*;
    pub use client_platform_runtime::web::web_storage::StorageInitError;
}

/// CPU worker requests and execution.
pub mod cpu {
    #[cfg(target_arch = "wasm32")]
    pub use crate::web::{initialize_bisac_reference, initialize_bundled_taxonomy};
    pub use cpu_host::{execute, execute_book_with_mobi, BookTask, CpuRequest, CpuResponse, ThumbnailBytes};
}

/// Mounted Kobo discovery.
#[cfg(not(target_arch = "wasm32"))]
pub use client_platform_runtime::kobo;

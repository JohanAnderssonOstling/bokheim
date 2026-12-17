//! Book files, verified staging, leases, and physical placement.
pub mod asset_store;
#[cfg(not(target_arch = "wasm32"))]
pub mod filesystem;
pub use asset_store::{AssetStore, AssetStoreError};
pub use book_access::BoxedBookReader;

#[cfg(not(target_arch = "wasm32"))]
pub mod import_move;
#[cfg(not(target_arch = "wasm32"))]
pub mod library_move;
#[cfg(not(target_arch = "wasm32"))]
pub mod manifest;

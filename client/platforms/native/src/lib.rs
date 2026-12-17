//! Native filesystem and device integration used by client services.
#![cfg(not(target_arch = "wasm32"))]
pub mod file_fingerprint;

pub mod filesystem;

#[cfg(feature = "websocket")]
pub mod socket;

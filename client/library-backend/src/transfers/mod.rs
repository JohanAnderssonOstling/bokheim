//! Book and cover execution, integrity checks, and credential refresh.

pub mod policy;
pub use sync_transport::{download_thumbnail_batch, negotiate_blobs, upload_thumbnail_batch, validate_streaming_asset_response};

mod error;

pub mod books;
pub mod deadline;

mod thumbnail_jobs;
pub mod thumbnails;
pub mod transfer;

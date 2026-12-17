//! Cover image limits shared by clients and servers.

/// One adjusted JPEG is used for all cover displays.
pub const THUMBNAIL_WIDTH: u32 = 300;

/// Maximum encoded size of a synchronized JPEG cover.
pub const MAX_THUMBNAIL_BYTES: u64 = 4 * 1024 * 1024;

//! Account and library change notifications.

use crate::LibraryId;

/// Best-effort wakeups carried by the authenticated WebSocket. Durable
/// state and cursors remain in the ordinary synchronization protocol.
/// Empty binary frames are heartbeats; clients echo them without reconciling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationMessage {
    Hello { heartbeat_seconds: u64, timeout_seconds: u64 },
    LibraryChanged { library_id: LibraryId },
    LibrariesChanged,
    Reconcile,
}

//! Typed access to durable account writes. Their storage format stays private.
use super::{LibraryEntry, LocalRegistry, RegistryResult};
use account_contract::LibraryId;
use rusqlite::params;

/// Set when a library joins the account under a new server id. Opening the
/// library with it republishes every record and queues every upload.
#[derive(Clone)]
pub struct RemoteReset(Vec<u8>);

impl LocalRegistry {
    pub fn remote_reset(&mut self, id: &LibraryId) -> RegistryResult<Option<RemoteReset>> {
        Ok(self.read_value(&format!("remote-reset:{id}"))?.map(RemoteReset))
    }

    pub fn acknowledge_remote_reset(&mut self, id: &LibraryId, reset: RemoteReset) -> RegistryResult<()> {
        self.clear_value_if_current(&format!("remote-reset:{id}"), &reset.0)
    }

    pub fn pending_library_name(&mut self, id: &LibraryId) -> RegistryResult<Option<String>> {
        self.read_value(&format!("pending-library-rename/{id}"))?.map(String::from_utf8).transpose().map_err(Into::into)
    }

    pub fn rename_library(&mut self, id: &LibraryId, name: &str) -> RegistryResult<LibraryEntry> {
        let existing = self.entry(id)?.ok_or("library not found")?;
        let entry = super::renamed_entry(&existing, name)?;
        let device_only = self.device_only(id)?;
        let tx = self.connection.transaction()?;
        tx.execute(include_str!("sql/update_library_name.sql"), params![id.to_string(), entry.library_name()])?;
        if !device_only {
            tx.execute(include_str!("sql/set_sync_disabled.sql"), params![format!("pending-library-rename/{id}"), entry.library_name().as_bytes()])?;
        }
        tx.commit()?;
        Ok(entry)
    }

    pub fn acknowledge_library_name(&mut self, id: &LibraryId, name: &str) -> RegistryResult<()> {
        self.clear_value_if_current(&format!("pending-library-rename/{id}"), name.as_bytes())
    }
}

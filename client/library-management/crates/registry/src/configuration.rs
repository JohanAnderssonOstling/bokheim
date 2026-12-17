//! A library is either an account library, whose records and books live on the
//! server, or a device library, which the server never sees.

use super::{LocalRegistry, RegistryResult};
use account_contract::LibraryId;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LibraryConfiguration {
    DeviceOnly,
    /// An account library created while signed out. Signing in binds it.
    Unbound,
    /// `remote` is the server library id. It is the local id unless cloud
    /// storage was turned off and on again, which never revives a deleted id.
    Account { owner: String, remote: LibraryId },
}

impl LibraryConfiguration {
    /// Every account library keeps its books in cloud storage.
    pub fn asset_storage_enabled(&self) -> bool {
        !self.device_only()
    }

    pub fn device_only(&self) -> bool {
        matches!(self, Self::DeviceOnly)
    }

    pub fn has_account(&self) -> bool {
        matches!(self, Self::Account { .. })
    }

    pub fn remote(&self, id: &LibraryId) -> LibraryId {
        match self {
            Self::Account { remote, .. } => *remote,
            Self::DeviceOnly | Self::Unbound => *id,
        }
    }

    pub fn accessible_to_account(&self, account: Option<&str>) -> bool {
        match self {
            Self::DeviceOnly | Self::Unbound => true,
            Self::Account { owner, .. } => account.is_none_or(|account| account == owner),
        }
    }

    fn bind(self, id: &LibraryId, owner: &str) -> RegistryResult<Self> {
        if owner.is_empty() {
            return Err("library account is empty".into());
        }
        match self {
            Self::DeviceOnly => Err("this library is kept only on this device".into()),
            Self::Account { owner: existing, .. } if existing != owner => Err("library belongs to another account".into()),
            Self::Account { owner, remote } => Ok(Self::Account { owner, remote }),
            Self::Unbound => Ok(Self::Account { owner: owner.to_owned(), remote: *id }),
        }
    }
}

fn read(connection: &Connection, id: &LibraryId) -> RegistryResult<LibraryConfiguration> {
    let bytes: Option<Vec<u8>> = connection.query_row("SELECT configuration FROM library_configuration WHERE library_id=?1", [id.to_string()], |row| row.get(0)).optional()?;
    match bytes {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        // Remote account snapshots can reference IDs before local attachment.
        None if !connection.query_row("SELECT EXISTS(SELECT 1 FROM library_registry WHERE library_id=?1)", [id.to_string()], |row| row.get::<_, bool>(0))? => Ok(LibraryConfiguration::Unbound),
        None => Err("library configuration is missing".into()),
    }
}

pub(super) fn write(connection: &Connection, id: &LibraryId, configuration: &LibraryConfiguration) -> RegistryResult<()> {
    connection.execute("INSERT INTO library_configuration(library_id,configuration) VALUES(?1,?2) ON CONFLICT(library_id) DO UPDATE SET configuration=excluded.configuration", params![id.to_string(), serde_json::to_vec(configuration)?])?;
    Ok(())
}

pub(super) fn create(connection: &Connection, id: &LibraryId, configuration: &LibraryConfiguration) -> RegistryResult<bool> {
    Ok(connection.execute("INSERT INTO library_configuration(library_id,configuration) VALUES(?1,?2) ON CONFLICT(library_id) DO NOTHING", params![id.to_string(), serde_json::to_vec(configuration)?])? != 0)
}

/// Remove the server library later, even if this device goes offline now.
pub(super) fn queue_remote_deletion(tx: &Transaction<'_>, remote: &LibraryId, owner: &str) -> RegistryResult<()> {
    tx.execute("INSERT INTO remote_deletion(library_id,owner) VALUES(?1,?2) ON CONFLICT(library_id) DO NOTHING", params![remote.to_string(), owner])?;
    Ok(())
}

impl LocalRegistry {
    pub fn configuration(&self, id: &LibraryId) -> RegistryResult<LibraryConfiguration> {
        read(&self.connection, id)
    }

    pub(super) fn accessible_to_account(&self, id: &LibraryId, account: Option<&str>) -> RegistryResult<bool> {
        Ok(self.configuration(id)?.accessible_to_account(account))
    }

    pub(super) fn device_only(&self, id: &LibraryId) -> RegistryResult<bool> {
        Ok(self.configuration(id)?.device_only())
    }

    pub(super) fn has_account(&self, id: &LibraryId) -> RegistryResult<bool> {
        Ok(self.configuration(id)?.has_account())
    }

    pub fn asset_storage_enabled(&self, id: &LibraryId) -> RegistryResult<bool> {
        Ok(self.configuration(id)?.asset_storage_enabled())
    }

    pub fn remote_library(&self, id: &LibraryId) -> RegistryResult<LibraryId> {
        Ok(self.configuration(id)?.remote(id))
    }

    /// The registered library that a server library id belongs to.
    pub fn local_library(&mut self, remote: &LibraryId) -> RegistryResult<Option<LibraryId>> {
        let entries = self
            .connection
            .prepare("SELECT configuration.library_id,configuration.configuration FROM library_configuration configuration JOIN library_registry USING(library_id)")?
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, bytes) in entries {
            let id = LibraryId::parse_str(&id)?;
            let configuration: LibraryConfiguration = serde_json::from_slice(&bytes)?;
            if !configuration.device_only() && configuration.remote(&id) == *remote {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Unbound libraries become device libraries. Account libraries leave
    /// through `leave_account`, which also removes the server library.
    pub(super) fn make_device_only(&mut self, id: &LibraryId) -> RegistryResult<()> {
        self.entry(id)?.ok_or("library not found")?;
        let tx = self.connection.transaction()?;
        if read(&tx, id)?.has_account() {
            return Err("account libraries leave their account by turning off cloud storage".into());
        }
        write(&tx, id, &LibraryConfiguration::DeviceOnly)?;
        tx.execute("DELETE FROM app_value WHERE key=?1", [format!("pending-library-rename/{id}")])?;
        tx.commit()?;
        Ok(())
    }

    /// The library keeps its local records and books. Its server library is
    /// deleted, so other devices drop their copy.
    pub fn leave_account(&mut self, id: &LibraryId) -> RegistryResult<()> {
        self.entry(id)?.ok_or("library not found")?;
        let tx = self.connection.transaction()?;
        if let LibraryConfiguration::Account { owner, remote } = read(&tx, id)? {
            queue_remote_deletion(&tx, &remote, &owner)?;
        }
        write(&tx, id, &LibraryConfiguration::DeviceOnly)?;
        tx.execute("DELETE FROM app_value WHERE key=?1 OR key=?2", params![format!("pending-library-rename/{id}"), format!("remote-reset:{id}")])?;
        tx.commit()?;
        Ok(())
    }

    /// A device library joins the account under a new server id. The reset
    /// token makes the next open republish every record to that library.
    pub fn join_account(&mut self, id: &LibraryId, owner: &str) -> RegistryResult<()> {
        self.entry(id)?.ok_or("library not found")?;
        if owner.is_empty() {
            return Err("sign in before enabling cloud storage".into());
        }
        let tx = self.connection.transaction()?;
        if !read(&tx, id)?.device_only() {
            return Err("this library already uses cloud storage".into());
        }
        write(&tx, id, &LibraryConfiguration::Account { owner: owner.to_owned(), remote: LibraryId::new_v4() })?;
        tx.execute(include_str!("sql/set_sync_disabled.sql"), params![format!("remote-reset:{id}"), uuid::Uuid::new_v4().as_bytes().as_slice()])?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn bind_library_account(&mut self, id: &LibraryId, account: &str) -> RegistryResult<LibraryConfiguration> {
        // Authorization checks an existing binding on every remote operation.
        // Only first-time binding needs a transaction and a durable write.
        let current = read(&self.connection, id)?;
        let bound = current.clone().bind(id, account)?;
        if current == bound {
            return Ok(bound);
        }
        let tx = self.connection.transaction()?;
        create(&tx, id, &LibraryConfiguration::Unbound)?;
        let configuration = read(&tx, id)?.bind(id, account)?;
        write(&tx, id, &configuration)?;
        tx.commit()?;
        Ok(configuration)
    }

    pub(super) fn bind_unowned_libraries(&mut self, account: &str) -> RegistryResult<()> {
        let tx = self.connection.transaction()?;
        let entries = tx.prepare("SELECT library_id,configuration FROM library_configuration")?.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        for (id, bytes) in entries {
            let configuration: LibraryConfiguration = serde_json::from_slice(&bytes)?;
            if matches!(configuration, LibraryConfiguration::Unbound) {
                let id = LibraryId::parse_str(&id)?;
                write(&tx, &id, &configuration.bind(&id, account)?)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pending_remote_deletions(&mut self) -> RegistryResult<Vec<(LibraryId, String)>> {
        let rows = self.connection.prepare("SELECT library_id,owner FROM remote_deletion ORDER BY library_id")?.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|(id, owner)| Ok((LibraryId::parse_str(&id)?, owner))).collect()
    }

    pub fn complete_remote_deletion(&mut self, remote: &LibraryId) -> RegistryResult<()> {
        self.connection.execute("DELETE FROM remote_deletion WHERE library_id=?1", [remote.to_string()])?;
        Ok(())
    }
}

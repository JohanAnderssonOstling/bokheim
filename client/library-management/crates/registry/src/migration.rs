//! Registry schema versions. Version 2 removed libraries that synced records
//! while keeping their books on one device.

use super::{configuration, LibraryConfiguration, LibraryId, RegistryResult, SCHEMA};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

pub(super) fn upgrade(connection: &mut Connection) -> RegistryResult<()> {
    // Serialize the version check with migration, including across processes.
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        0 => tx.execute_batch(SCHEMA)?,
        1 => {
            tx.execute_batch(SCHEMA)?;
            binary_configurations(&tx)?;
        }
        2 => {}
        _ => return Err(format!("unsupported device registry schema version {version}; expected version 0, 1 or 2").into()),
    }
    tx.pragma_update(None, "user_version", 2)?;
    tx.commit()?;
    Ok(())
}

/// Libraries with cloud storage off become device libraries, and their server
/// library is queued for deletion. The others keep their id on the server.
fn binary_configurations(tx: &Transaction<'_>) -> RegistryResult<()> {
    let rows = tx.prepare("SELECT library_id,configuration FROM library_configuration")?.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    for (id, bytes) in rows {
        let parsed = LibraryId::parse_str(&id)?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        let cloud = value["storage"] != "local";
        let owner = value["owner"].as_str().map(str::to_owned);
        let configuration = match (value["mode"].as_str(), owner) {
            (Some("account"), Some(owner)) if cloud => LibraryConfiguration::Account { owner, remote: parsed },
            (Some("account"), Some(owner)) => {
                configuration::queue_remote_deletion(tx, &parsed, &owner)?;
                LibraryConfiguration::DeviceOnly
            }
            (Some("unbound"), _) if cloud => LibraryConfiguration::Unbound,
            _ => LibraryConfiguration::DeviceOnly,
        };
        configuration::write(tx, &parsed, &configuration)?;
        if configuration.device_only() {
            tx.execute("DELETE FROM app_value WHERE key=?1", params![format!("pending-library-rename/{id}")])?;
        }
    }
    tx.execute("DELETE FROM app_value WHERE key GLOB 'pending-cloud-storage:*' OR key GLOB 'cloud-storage-reset:*'", [])?;
    Ok(())
}

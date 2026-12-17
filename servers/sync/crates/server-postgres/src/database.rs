//! Shared PostgreSQL connection and explicit schema setup/upgrades.

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use sync_common::SyncGeneration;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatabasePoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
    pub idle_timeout: Duration,
}

impl Default for DatabasePoolConfig {
    fn default() -> Self {
        Self { max_connections: 32, min_connections: 2, acquire_timeout: Duration::from_secs(5), idle_timeout: Duration::from_secs(10 * 60) }
    }
}

impl DatabasePoolConfig {
    pub fn from_env() -> Result<Self, String> {
        Self::from_values(|name| std::env::var(name).ok())
    }

    fn from_values(mut value: impl FnMut(&str) -> Option<String>) -> Result<Self, String> {
        let defaults = Self::default();
        let max_connections = parse_bounded_u32(value("BOKHEIM_DATABASE_MAX_CONNECTIONS"), defaults.max_connections, 2, 256, "BOKHEIM_DATABASE_MAX_CONNECTIONS")?;
        let min_connections = parse_bounded_u32(value("BOKHEIM_DATABASE_MIN_CONNECTIONS"), defaults.min_connections, 0, max_connections, "BOKHEIM_DATABASE_MIN_CONNECTIONS")?;
        let acquire_seconds = parse_bounded_u64(value("BOKHEIM_DATABASE_ACQUIRE_TIMEOUT_SECONDS"), defaults.acquire_timeout.as_secs(), 1, 60, "BOKHEIM_DATABASE_ACQUIRE_TIMEOUT_SECONDS")?;
        let idle_seconds = parse_bounded_u64(value("BOKHEIM_DATABASE_IDLE_TIMEOUT_SECONDS"), defaults.idle_timeout.as_secs(), 30, 24 * 60 * 60, "BOKHEIM_DATABASE_IDLE_TIMEOUT_SECONDS")?;
        Ok(Self { max_connections, min_connections, acquire_timeout: Duration::from_secs(acquire_seconds), idle_timeout: Duration::from_secs(idle_seconds) })
    }
}

fn parse_bounded_u32(raw: Option<String>, default: u32, minimum: u32, maximum: u32, name: &str) -> Result<u32, String> {
    let value = raw.map(|raw| raw.parse::<u32>().map_err(|_| format!("{name} must be an integer"))).transpose()?.unwrap_or(default);
    (minimum..=maximum).contains(&value).then_some(value).ok_or_else(|| format!("{name} must be between {minimum} and {maximum}"))
}

fn parse_bounded_u64(raw: Option<String>, default: u64, minimum: u64, maximum: u64, name: &str) -> Result<u64, String> {
    let value = raw.map(|raw| raw.parse::<u64>().map_err(|_| format!("{name} must be an integer"))).transpose()?.unwrap_or(default);
    (minimum..=maximum).contains(&value).then_some(value).ok_or_else(|| format!("{name} must be between {minimum} and {maximum}"))
}

#[derive(Clone)]
pub struct PostgresDatabase {
    pool: PgPool,
    cleanup: Arc<Notify>,
}

impl PostgresDatabase {
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool, cleanup: Arc::new(Notify::new()) }
    }

    /// Shared by the account, sync and asset services within this server.
    pub fn asset_cleanup_signal(&self) -> Arc<Notify> {
        self.cleanup.clone()
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

pub async fn connect(database_url: &str) -> Result<PostgresDatabase, sqlx::Error> {
    PgPool::connect(database_url).await.map(PostgresDatabase::from_pool)
}

pub async fn connect_configured(database_url: &str, config: DatabasePoolConfig) -> Result<PostgresDatabase, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(config.max_connections)
        .min_connections(config.min_connections)
        .acquire_timeout(config.acquire_timeout)
        .idle_timeout(Some(config.idle_timeout))
        .connect(database_url)
        .await
        .map(PostgresDatabase::from_pool)
}

const SCHEMA_VERSION: i32 = 24;

/// Applies the initial schema to an empty database, installing shared trigger
/// functions before the domain tables that use them.
pub async fn migrate(database: &PostgresDatabase) -> Result<(), sqlx::Error> {
    const SCHEMA_FILES: &[&str] = &[
        include_str!("../schema/01_core.sql"),
        include_str!("../schema/02_accounts.sql"),
        include_str!("../schema/09_metadata_updates.sql"),
        include_str!("../schema/03_sync.sql"),
        include_str!("../schema/04_assets.sql"),
        include_str!("../schema/05_billing.sql"),
        include_str!("../schema/06_scheduled_billing.sql"),
        include_str!("../schema/07_maintenance.sql"),
        include_str!("../schema/08_asset_cleanup.sql"),
    ];
    let mut transaction = database.pool().begin().await?;
    for file in SCHEMA_FILES {
        sqlx::raw_sql(file).execute(&mut *transaction).await?;
    }
    transaction.commit().await
}

/// Whether startup must apply a supported relational schema upgrade.
pub async fn needs_upgrade(database: &PostgresDatabase) -> Result<bool, sqlx::Error> {
    let version: i32 = sqlx::query_scalar("SELECT version FROM bokheim_schema_version").fetch_one(database.pool()).await?;
    match version {
        SCHEMA_VERSION => Ok(false),
        20..=23 => Ok(true),
        _ => Err(sqlx::Error::Protocol(format!("unsupported sync schema version {version}; expected 20 to {SCHEMA_VERSION}"))),
    }
}

/// Atomic relational step used by startup and explicit maintenance commands.
pub async fn upgrade_schema(database: &PostgresDatabase) -> Result<(), sqlx::Error> {
    let mut transaction = database.pool().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('bokheim-schema-upgrade'))").execute(&mut *transaction).await?;
    sqlx::query("LOCK TABLE bokheim_schema_version IN ACCESS EXCLUSIVE MODE").execute(&mut *transaction).await?;
    let version: i32 = sqlx::query_scalar("SELECT version FROM bokheim_schema_version").fetch_one(&mut *transaction).await?;
    match version {
        SCHEMA_VERSION => {}
        20..=23 => {
            if version == 20 {
                sqlx::raw_sql(include_str!("../schema/07_maintenance.sql")).execute(&mut *transaction).await?;
            }
            if version < 22 {
                sqlx::raw_sql(include_str!("../schema/08_asset_cleanup.sql")).execute(&mut *transaction).await?;
            }
            if version < 23 {
                sqlx::raw_sql(include_str!("../schema/09_metadata_updates.sql")).execute(&mut *transaction).await?;
            }
            // Every account library keeps its books in cloud storage. Libraries
            // that had cloud storage off become device libraries on the client.
            sqlx::raw_sql(
                "UPDATE libraries SET deleted_at=now(), name='Deleted library' WHERE NOT cloud_storage_enabled AND deleted_at IS NULL;
                DELETE FROM sync_state state USING libraries library WHERE library.id=state.library_id AND NOT library.cloud_storage_enabled;
                DELETE FROM sync_library_revision revision USING libraries library WHERE library.id=revision.library_id AND NOT library.cloud_storage_enabled;
                DROP TABLE cloud_storage_change;
                ALTER TABLE libraries DROP COLUMN cloud_storage_enabled, DROP COLUMN storage_configuration;
                ALTER TABLE user_blob_charge ADD COLUMN byte_checksum bytea;
                UPDATE user_blob_charge charge SET byte_checksum=object.byte_checksum FROM blob_object object WHERE object.content_hash=charge.content_hash;
                ALTER TABLE user_blob_charge ALTER COLUMN byte_checksum SET NOT NULL,
                    DROP CONSTRAINT user_blob_charge_content_hash_fkey,
                    ADD CONSTRAINT user_blob_charge_byte_checksum_fkey FOREIGN KEY(byte_checksum) REFERENCES canonical_blob_object(byte_checksum) ON DELETE RESTRICT;
                CREATE INDEX user_blob_charge_checksum ON user_blob_charge(byte_checksum);
                ALTER TABLE library_blob_claim DROP CONSTRAINT library_blob_claim_content_hash_fkey,
                    ADD CONSTRAINT library_blob_claim_user_id_content_hash_fkey FOREIGN KEY(user_id, content_hash) REFERENCES user_blob_charge(user_id, content_hash);
                CREATE TABLE book_file_relocation (content_hash bytea PRIMARY KEY, byte_checksum bytea NOT NULL);
                INSERT INTO book_file_relocation SELECT content_hash, byte_checksum FROM blob_object WHERE content_hash<>byte_checksum;
                DROP TABLE blob_object;
                DROP TRIGGER IF EXISTS queue_released_claims ON library_blob_claim;
                CREATE OR REPLACE FUNCTION queue_released_books() RETURNS trigger LANGUAGE plpgsql AS $fn$
                BEGIN
                    INSERT INTO asset_cleanup_queue(kind, content_hash)
                    SELECT DISTINCT 'book', byte_checksum FROM released_rows;
                    RETURN NULL;
                END;
                $fn$;
                ALTER TABLE bokheim_schema_version DROP CONSTRAINT bokheim_schema_version_version_check;
                UPDATE bokheim_schema_version SET version=24;
                ALTER TABLE bokheim_schema_version ADD CONSTRAINT bokheim_schema_version_version_check CHECK(version=24);",
            )
            .execute(&mut *transaction)
            .await?;
        }
        _ => return Err(sqlx::Error::Protocol(format!("unsupported sync schema upgrade from {version}; expected 20 to {SCHEMA_VERSION}"))),
    }
    transaction.commit().await
}

/// Verify that startup or explicit maintenance completed every upgrade.
pub async fn verify_schema(database: &PostgresDatabase) -> Result<(), sqlx::Error> {
    let version: i32 = sqlx::query_scalar("SELECT version FROM bokheim_schema_version").fetch_one(database.pool()).await?;
    if version != SCHEMA_VERSION {
        return Err(sqlx::Error::Protocol(format!("unsupported sync schema version {version}; expected {SCHEMA_VERSION}")));
    }
    Ok(())
}

/// Invalidates pre-restore checkpoints without changing state or authored
/// versions. Run after restoring/replacing history, before resuming traffic.
pub async fn rotate_sync_generation(database: &PostgresDatabase) -> Result<SyncGeneration, sqlx::Error> {
    verify_schema(database).await?;
    let generation = SyncGeneration::new_v4();
    let mut transaction = database.pool().begin().await?;
    // Exchanges hold ROW SHARE on libraries through their row-locking query.
    // Drain those writers here instead of locking the shared history row on
    // every push. Snapshot-based pulls can finish against the old generation.
    sqlx::query("LOCK TABLE libraries IN EXCLUSIVE MODE").execute(&mut *transaction).await?;
    let generation = sqlx::query_scalar("UPDATE sync_history SET generation=$1 WHERE singleton=true RETURNING generation").bind(generation).fetch_one(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(generation)
}

pub async fn check_ready(database: &PostgresDatabase) -> Result<(), sqlx::Error> {
    verify_schema(database).await
}

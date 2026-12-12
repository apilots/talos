//! Shared SQLite row extraction, JSON serialization, and `:memory:` setup helpers.

use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, SqliteStorage};

#[cfg(test)]
use crate::session::{DatabaseSessionStore, SessionRecord, SessionStore};

/// Opens an empty single-connection SQLite `:memory:` storage instance for migration/schema tests.
#[cfg(test)]
pub(crate) async fn empty_in_memory_sqlite() -> TalosResult<SqliteStorage> {
    SqliteStorage::new_with_max_connections(":memory:", 1).await
}

/// Opens an in-memory SQLite storage instance and runs all migrations with version `< before_version`.
#[cfg(test)]
pub(crate) async fn sqlite_before_migration(before_version: i64) -> SqliteStorage {
    let storage = empty_in_memory_sqlite().await.unwrap();
    migrate_before(storage.pool(), before_version).await;
    storage
}

/// Prepare a legacy schema without changing the caller's database or pool settings.
#[cfg(test)]
pub(crate) async fn migrate_before(pool: &sqlx::SqlitePool, before_version: i64) {
    let all = sqlx::migrate::Migrator::new(crate::migration::test_migrations_dir())
        .await
        .unwrap();
    let subset = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|migration| migration.version < before_version)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    subset.run(pool).await.unwrap();
}

/// Opens a migrated single-connection SQLite `:memory:` storage instance for isolated tests.
pub(crate) async fn in_memory_sqlite() -> TalosResult<SqliteStorage> {
    in_memory_sqlite_with_max_connections(1).await
}

/// Opens a migrated SQLite fixture with the requested pool size.
async fn in_memory_sqlite_with_max_connections(max_connections: u32) -> TalosResult<SqliteStorage> {
    migrated_sqlite(":memory:", max_connections).await
}

async fn migrated_sqlite(database: &str, max_connections: u32) -> TalosResult<SqliteStorage> {
    let storage = SqliteStorage::new_with_max_connections(database, max_connections).await?;
    let migrations =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    crate::migration::run_migrations(storage.pool(), &migrations).await?;
    Ok(storage)
}

#[cfg(test)]
pub(crate) async fn file_backed_sqlite(
    database: &Path,
    max_connections: u32,
) -> Arc<SqliteStorage> {
    Arc::new(
        migrated_sqlite(
            database
                .to_str()
                .expect("SQLite fixture path must be UTF-8"),
            max_connections,
        )
        .await
        .expect("file-backed SQLite fixture must open and migrate"),
    )
}

/// Seed a migrated single-connection database while keeping its temporary directory alive.
#[cfg(test)]
pub(crate) async fn file_backed_session_store(
    filename: &str,
    record: &SessionRecord,
) -> (DatabaseSessionStore, Arc<SqliteStorage>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let storage = file_backed_sqlite(&directory.path().join(filename), 1).await;
    let store = DatabaseSessionStore::new(storage.clone()).await.unwrap();
    store.insert_session_record(record).await.unwrap();
    (store, storage, directory)
}

/// Opens a shared migrated SQLite `:memory:` storage instance wrapped in `Arc`.
pub async fn in_memory_storage() -> TalosResult<Arc<SqliteStorage>> {
    in_memory_storage_with_max_connections(1).await
}

/// Open a shared migrated fixture with an explicit pool size for concurrent sessions.
pub async fn in_memory_storage_with_max_connections(
    max_connections: u32,
) -> TalosResult<Arc<SqliteStorage>> {
    Ok(Arc::new(
        in_memory_sqlite_with_max_connections(max_connections).await?,
    ))
}

pub(crate) fn encode_json<T: Serialize + ?Sized>(value: &T, label: &str) -> TalosResult<String> {
    serde_json::to_string(value).map_err(|error| {
        TalosError::internal_with_source(
            format!("Encode {label}; technical details were withheld."),
            error,
        )
    })
}

pub(crate) fn decode_json<T: DeserializeOwned>(raw: &str, label: &str) -> TalosResult<T> {
    serde_json::from_str(raw).map_err(|error| {
        TalosError::internal_with_source(
            format!("Decode {label}; technical details were withheld."),
            error,
        )
    })
}

pub(crate) fn required_string(
    row: &Row,
    column: &str,
    message: &'static str,
    diagnostic_label: &str,
) -> TalosResult<String> {
    row.get_string(column).ok_or_else(|| {
        TalosError::internal(message).context(format!("{diagnostic_label} is missing {column}"))
    })
}

pub(crate) fn required_non_empty_string(
    row: &Row,
    column: &str,
    message: &'static str,
    diagnostic_label: &str,
) -> TalosResult<String> {
    row.get_string(column)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            TalosError::internal(message).context(format!("{diagnostic_label} is missing {column}"))
        })
}

pub(crate) fn required_i64(
    row: &Row,
    column: &str,
    message: &'static str,
    diagnostic_label: &str,
) -> TalosResult<i64> {
    row.get_i64(column).ok_or_else(|| {
        TalosError::internal(message).context(format!("{diagnostic_label} is missing {column}"))
    })
}

pub(crate) fn non_negative_i64_as<T>(row: &Row, column: &str) -> T
where
    T: TryFrom<i64> + Default,
{
    row.get_i64(column)
        .unwrap_or_default()
        .try_into()
        .unwrap_or_default()
}

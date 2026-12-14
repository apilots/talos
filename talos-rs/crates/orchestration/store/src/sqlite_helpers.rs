//! Shared SQLite row extraction, JSON serialization, and `:memory:` setup helpers.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::Row as SqlxRow;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, SqliteStorage, SqliteWriteTransaction, Storage, StorageTransaction};

pub(crate) const VISIBLE_EVENT_COLUMNS: &str =
    "event_seq, session_id, turn_id, sequence, occurred_at, persisted_at, payload_json";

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

pub(crate) fn opt_encode_json<T: Serialize + ?Sized>(
    value: Option<&T>,
    label: &str,
) -> TalosResult<Option<String>> {
    value.map(|v| encode_json(v, label)).transpose()
}

pub(crate) fn decode_json<T: DeserializeOwned>(raw: &str, label: &str) -> TalosResult<T> {
    serde_json::from_str(raw).map_err(|error| {
        TalosError::internal_with_source(
            format!("Decode {label}; technical details were withheld."),
            error,
        )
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

pub(crate) fn storage_error(action: &'static str) -> impl FnOnce(sqlx::Error) -> TalosError {
    move |error| talos_storage::database_error(action, error)
}

pub(crate) fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(|database| database.is_unique_violation())
}

pub(crate) fn talos_error_is_unique_violation(error: &TalosError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<sqlx::Error>())
        .is_some_and(is_unique_violation)
}

pub(crate) fn validate_positive_limit(limit: usize, label: &str) -> TalosResult<i64> {
    if limit == 0 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{label} must be greater than zero"),
        ));
    }
    i64::try_from(limit).map_err(|_| {
        TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{label} is too large"),
        )
    })
}

pub(crate) fn finalize_keyset_page<T, C>(
    mut items: Vec<T>,
    limit: usize,
    cursor_of: impl FnOnce(&T) -> C,
) -> (Vec<T>, Option<C>) {
    let has_more = items.len() > limit;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = has_more.then(|| items.last().map(cursor_of)).flatten();
    (items, next_cursor)
}

/// Executes an async block inside a `SqliteWriteTransaction`, rolling back on error.
pub(crate) async fn with_write_tx<T>(
    storage: &SqliteStorage,
    operation: impl AsyncFnOnce(&mut SqliteWriteTransaction) -> TalosResult<T>,
) -> TalosResult<T> {
    let mut tx = storage.write_transaction().await?;
    match operation(&mut tx).await {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}

/// Concise typed column accessors for `sqlx::sqlite::SqliteRow`.
pub(crate) trait SqliteRowExt {
    fn col<T>(&self, column: &str) -> TalosResult<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>;
    fn bool_col(&self, column: &str) -> TalosResult<bool>;
    fn u64_col(&self, column: &str) -> TalosResult<u64>;
    fn opt_u64_col(&self, column: &str) -> TalosResult<Option<u64>>;
    fn json_col<T: DeserializeOwned>(&self, column: &str) -> TalosResult<T>;
    fn opt_json_col<T: DeserializeOwned>(&self, column: &str) -> TalosResult<Option<T>>;
}

impl SqliteRowExt for sqlx::sqlite::SqliteRow {
    fn col<T>(&self, column: &str) -> TalosResult<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
    {
        self.try_get::<T, _>(column)
            .map_err(|error| talos_storage::database_error("read stored record", error))
    }

    fn bool_col(&self, column: &str) -> TalosResult<bool> {
        Ok(self.col::<Option<i64>>(column)?.unwrap_or_default() != 0)
    }

    fn u64_col(&self, column: &str) -> TalosResult<u64> {
        u64::try_from(self.col::<i64>(column)?).map_err(|_| negative_int(column))
    }

    fn opt_u64_col(&self, column: &str) -> TalosResult<Option<u64>> {
        self.col::<Option<i64>>(column)?
            .map(|value| u64::try_from(value).map_err(|_| negative_int(column)))
            .transpose()
    }

    fn json_col<T: DeserializeOwned>(&self, column: &str) -> TalosResult<T> {
        let raw: String = self.col(column)?;
        decode_json(&raw, column)
    }

    fn opt_json_col<T: DeserializeOwned>(&self, column: &str) -> TalosResult<Option<T>> {
        self.col::<Option<String>>(column)?
            .map(|raw| decode_json(&raw, column))
            .transpose()
    }
}

/// Concise typed column accessors for `talos_storage::Row`.
pub(crate) trait StorageRowExt {
    fn req_str(&self, column: &str, message: &'static str) -> TalosResult<String>;
    fn req_non_empty(&self, column: &str, message: &'static str) -> TalosResult<String>;
    fn opt_non_empty(&self, column: &str) -> Option<String>;
    fn opt_trimmed(&self, column: &str) -> Option<String>;
    fn req_i64(&self, column: &str, message: &'static str) -> TalosResult<i64>;
    fn req_u64(&self, column: &str, message: &'static str) -> TalosResult<u64>;
    fn bool_col(&self, column: &str) -> bool;
    fn json_col<T: DeserializeOwned>(&self, column: &str, label: &str) -> TalosResult<T>;
    fn opt_json_col<T: DeserializeOwned>(
        &self,
        column: &str,
        label: &str,
    ) -> TalosResult<Option<T>>;
    fn enum_col<T: DeserializeOwned>(&self, column: &str, label: &str) -> TalosResult<T>;
    fn opt_enum_col<T: DeserializeOwned>(
        &self,
        column: &str,
        label: &str,
    ) -> TalosResult<Option<T>>;
}

pub(crate) fn normalized_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

impl StorageRowExt for Row {
    fn req_str(&self, column: &str, message: &'static str) -> TalosResult<String> {
        self.get_string(column)
            .ok_or_else(|| missing_col(column, message))
    }

    fn req_non_empty(&self, column: &str, message: &'static str) -> TalosResult<String> {
        self.opt_non_empty(column)
            .ok_or_else(|| missing_col(column, message))
    }

    fn opt_non_empty(&self, column: &str) -> Option<String> {
        self.get_string(column).filter(|raw| !raw.trim().is_empty())
    }

    fn opt_trimmed(&self, column: &str) -> Option<String> {
        normalized_optional_string(self.get_string(column))
    }

    fn req_i64(&self, column: &str, message: &'static str) -> TalosResult<i64> {
        self.get_i64(column)
            .ok_or_else(|| missing_col(column, message))
    }

    fn req_u64(&self, column: &str, message: &'static str) -> TalosResult<u64> {
        u64::try_from(self.req_i64(column, message)?)
            .map_err(|_| TalosError::internal(message).context(format!("{column} is negative")))
    }

    fn bool_col(&self, column: &str) -> bool {
        self.get_i64(column).unwrap_or_default() != 0
    }

    fn json_col<T: DeserializeOwned>(&self, column: &str, label: &str) -> TalosResult<T> {
        decode_json(
            &self.req_str(column, "Stored JSON field is missing.")?,
            label,
        )
    }

    fn opt_json_col<T: DeserializeOwned>(
        &self,
        column: &str,
        label: &str,
    ) -> TalosResult<Option<T>> {
        self.get_string(column)
            .map(|raw| decode_json(&raw, label))
            .transpose()
    }

    fn enum_col<T: DeserializeOwned>(&self, column: &str, label: &str) -> TalosResult<T> {
        decode_enum_str(
            self.req_str(column, "Stored enum field is missing.")?,
            label,
        )
    }

    fn opt_enum_col<T: DeserializeOwned>(
        &self,
        column: &str,
        label: &str,
    ) -> TalosResult<Option<T>> {
        self.get_string(column)
            .map(|raw| decode_enum_str(raw, label))
            .transpose()
    }
}

fn missing_col(column: &str, message: &'static str) -> TalosError {
    TalosError::internal(message).context(format!("missing {column}"))
}

fn negative_int(column: &str) -> TalosError {
    TalosError::internal("Stored integer value is negative.")
        .context(format!("{column} is negative"))
}

fn decode_enum_str<T: DeserializeOwned>(raw: String, label: &str) -> TalosResult<T> {
    serde_json::from_value(serde_json::Value::String(raw)).map_err(|error| {
        TalosError::internal_with_source(
            format!("Decode {label}; technical details were withheld."),
            error,
        )
    })
}

/// Shared single-row and existence helpers for `Storage` and `StorageTransaction`.
pub(crate) trait StorageQueryExt: Storage {
    fn query_opt<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [&'a str],
    ) -> impl Future<Output = TalosResult<Option<Row>>> + Send + 'a {
        async move { Ok(self.query(sql, params).await?.into_iter().next()) }
    }

    fn exists<'a>(
        &'a self,
        sql: &'a str,
        params: &'a [&'a str],
    ) -> impl Future<Output = TalosResult<bool>> + Send + 'a {
        async move { Ok(!self.query(sql, params).await?.is_empty()) }
    }
}

impl<S: Storage + ?Sized> StorageQueryExt for S {}

pub(crate) trait StorageTxQueryExt: StorageTransaction {
    fn query_opt<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [&'a str],
    ) -> impl Future<Output = TalosResult<Option<Row>>> + Send + 'a {
        async move { Ok(self.query(sql, params).await?.into_iter().next()) }
    }

    fn exists<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [&'a str],
    ) -> impl Future<Output = TalosResult<bool>> + Send + 'a {
        async move { Ok(!self.query(sql, params).await?.is_empty()) }
    }
}

impl<T: StorageTransaction + ?Sized> StorageTxQueryExt for T {}

/// Builds parameterized `INSERT` statements without allocating intermediate `serde_json::Value` trees.
pub(crate) struct RowBuilder {
    columns: Vec<&'static str>,
    values: Vec<Option<String>>,
}

impl RowBuilder {
    pub(crate) fn new() -> Self {
        Self {
            columns: Vec::new(),
            values: Vec::new(),
        }
    }

    pub(crate) fn str(&mut self, column: &'static str, value: impl Into<String>) -> &mut Self {
        self.columns.push(column);
        self.values.push(Some(value.into()));
        self
    }

    pub(crate) fn opt_str(&mut self, column: &'static str, value: Option<String>) -> &mut Self {
        self.columns.push(column);
        self.values.push(value);
        self
    }

    pub(crate) fn num(&mut self, column: &'static str, value: impl ToString) -> &mut Self {
        self.str(column, value.to_string())
    }

    pub(crate) fn build_insert(&self, table: &str, suffix: &str) -> (String, Vec<&str>) {
        let cols = self.columns.join(", ");
        let phs = self
            .values
            .iter()
            .map(|v| if v.is_some() { "?" } else { "NULLIF(?, '')" })
            .collect::<Vec<_>>()
            .join(", ");
        let params = self
            .values
            .iter()
            .map(|v| v.as_deref().unwrap_or(""))
            .collect();
        (
            format!("INSERT INTO {table} ({cols}) VALUES ({phs}){suffix}"),
            params,
        )
    }
}

macro_rules! sqlite_str_enum {
    ($vis:vis $parse:ident, $ty:ty, $err_msg:literal, { $($str:literal => $variant:path),+ $(,)? }) => {
        $vis fn $parse(value: &str) -> talos_error::TalosResult<$ty> {
            match value {
                $($str => Ok($variant)),+,
                _ => Err(talos_error::TalosError::internal($err_msg)
                    .context(format!("unexpected enum value '{value}'"))),
            }
        }
    };
    ($vis:vis $as_str:ident, $parse:ident, $ty:ty, $err_msg:literal, { $($str:literal => $variant:path),+ $(,)? }) => {
        $vis const fn $as_str(value: $ty) -> &'static str {
            match value {
                $($variant => $str),+
            }
        }
        $crate::sqlite_helpers::sqlite_str_enum!($vis $parse, $ty, $err_msg, { $($str => $variant),+ });
    };
}

pub(crate) use sqlite_str_enum;

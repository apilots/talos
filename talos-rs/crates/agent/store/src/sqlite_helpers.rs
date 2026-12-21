//! SQLite error mapping, row decoding, and pool-scoped transaction helpers.

use sqlx::{Sqlite, SqlitePool, Transaction};
use talos_error::{TalosError, TalosResult};

pub(crate) use talos_storage::{
    decode_json, encode_json, sqlite_str_enum, storage_error, SqliteRowExt,
};

pub(crate) async fn with_tx<T>(
    pool: &SqlitePool,
    action: &'static str,
    operation: impl AsyncFnOnce(&mut Transaction<'_, Sqlite>) -> TalosResult<T>,
) -> TalosResult<T> {
    let mut tx = pool.begin().await.map_err(storage_error(action))?;
    let value = operation(&mut tx).await?;
    tx.commit().await.map_err(storage_error(action))?;
    Ok(value)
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

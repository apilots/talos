//! Shared SQLite error mapping, transaction, and row-decoding helpers.

use serde::{de::DeserializeOwned, Serialize};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use talos_error::{TalosError, TalosResult};

pub(crate) fn storage_error(action: &'static str) -> impl FnOnce(sqlx::Error) -> TalosError {
    move |error| talos_storage::database_error(action, error)
}

pub(crate) fn encode_json<T: Serialize + ?Sized>(value: &T, label: &str) -> TalosResult<String> {
    serde_json::to_string(value)
        .map_err(|error| TalosError::internal_with_source(format!("Encode {label}."), error))
}

pub(crate) fn decode_json<T: DeserializeOwned>(raw: &str, label: &str) -> TalosResult<T> {
    serde_json::from_str(raw)
        .map_err(|error| TalosError::internal_with_source(format!("Decode {label}."), error))
}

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

pub(crate) trait SqliteRowExt {
    fn col<T>(&self, column: &str) -> TalosResult<T>
    where
        T: for<'r> sqlx::Decode<'r, Sqlite> + sqlx::Type<Sqlite>;
    fn opt_u64_col(&self, column: &str) -> TalosResult<Option<u64>>;
}

impl SqliteRowExt for sqlx::sqlite::SqliteRow {
    fn col<T>(&self, column: &str) -> TalosResult<T>
    where
        T: for<'r> sqlx::Decode<'r, Sqlite> + sqlx::Type<Sqlite>,
    {
        self.try_get::<T, _>(column)
            .map_err(|error| talos_storage::database_error("read stored record", error))
    }

    fn opt_u64_col(&self, column: &str) -> TalosResult<Option<u64>> {
        self.col::<Option<i64>>(column)?
            .map(|value| {
                u64::try_from(value).map_err(|_| {
                    TalosError::internal(
                        "invalid negative integer column; technical details were withheld.",
                    )
                    .context(format!("invalid negative {column}: {value}"))
                })
            })
            .transpose()
    }
}

macro_rules! sqlite_str_enum {
    ($vis:vis $as_str:ident, $parse:ident, $ty:ty, $err_msg:literal, { $($str:literal => $variant:path),+ $(,)? }) => {
        $vis const fn $as_str(value: $ty) -> &'static str {
            match value {
                $($variant => $str),+
            }
        }
        $vis fn $parse(value: &str) -> talos_error::TalosResult<$ty> {
            match value {
                $($str => Ok($variant)),+,
                _ => Err(talos_error::TalosError::internal($err_msg)
                    .context(format!("unexpected enum value '{value}'"))),
            }
        }
    };
}

pub(crate) use sqlite_str_enum;

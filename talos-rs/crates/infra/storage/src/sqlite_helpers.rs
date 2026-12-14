//! Generic SQLite row extraction, JSON codecs, and error mapping shared across Stores.

use serde::{de::DeserializeOwned, Serialize};
use sqlx::Row as SqlxRow;
use talos_error::{TalosError, TalosResult};

pub fn storage_error(action: &'static str) -> impl FnOnce(sqlx::Error) -> TalosError {
    move |error| crate::database_error(action, error)
}

pub fn encode_json<T: Serialize + ?Sized>(value: &T, label: &str) -> TalosResult<String> {
    serde_json::to_string(value).map_err(|error| {
        TalosError::internal_with_source(
            format!("Encode {label}; technical details were withheld."),
            error,
        )
    })
}

pub fn opt_encode_json<T: Serialize + ?Sized>(
    value: Option<&T>,
    label: &str,
) -> TalosResult<Option<String>> {
    value.map(|v| encode_json(v, label)).transpose()
}

pub fn decode_json<T: DeserializeOwned>(raw: &str, label: &str) -> TalosResult<T> {
    serde_json::from_str(raw).map_err(|error| {
        TalosError::internal_with_source(
            format!("Decode {label}; technical details were withheld."),
            error,
        )
    })
}

fn negative_int(column: &str) -> TalosError {
    TalosError::internal("Stored integer value is negative.")
        .context(format!("{column} is negative"))
}

/// Concise typed column accessors for `sqlx::sqlite::SqliteRow`.
pub trait SqliteRowExt {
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
            .map_err(|error| crate::database_error("read stored record", error))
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

#[macro_export]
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
        $crate::sqlite_str_enum!($vis $parse, $ty, $err_msg, { $($str => $variant),+ });
    };
}

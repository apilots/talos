//! Typed projections for abstract storage rows and transactions.

use std::future::Future;

use serde::de::DeserializeOwned;
use talos_error::{TalosError, TalosResult};

use crate::{decode_json, Row, Storage, StorageTransaction};

pub fn non_negative_i64_as<T>(row: &Row, column: &str) -> T
where
    T: TryFrom<i64> + Default,
{
    row.get_i64(column)
        .unwrap_or_default()
        .try_into()
        .unwrap_or_default()
}

/// Concise typed column accessors for `Row`.
pub trait StorageRowExt {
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

pub fn normalized_optional_string(value: Option<String>) -> Option<String> {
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

fn decode_enum_str<T: DeserializeOwned>(raw: String, label: &str) -> TalosResult<T> {
    serde_json::from_value(serde_json::Value::String(raw)).map_err(|error| {
        TalosError::internal_with_source(
            format!("Decode {label}; technical details were withheld."),
            error,
        )
    })
}

/// Shared single-row and existence helpers for `Storage` and `StorageTransaction`.
pub trait StorageQueryExt: Storage {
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

pub trait StorageTxQueryExt: StorageTransaction {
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

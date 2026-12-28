use sqlx::sqlite::SqliteRow;
use talos_error::{TalosError, TalosResult};
use talos_types::TokenUsage;

use crate::sqlite_helpers::SqliteRowExt;

pub(super) const USAGE_AGGREGATE_COLUMNS: &str = "SUM(input_tokens) AS input_tokens,
    SUM(output_tokens) AS output_tokens, SUM(total_tokens) AS total_tokens,
    SUM(reasoning_tokens) AS reasoning_tokens,
    SUM(cache_creation_input_tokens) AS cache_creation_input_tokens,
    SUM(cache_read_input_tokens) AS cache_read_input_tokens,
    COUNT(*) > 0 AS usage_available";

/// Profile counts missing cache counters as zero.
pub(super) fn profile_usage(mut usage: TokenUsage) -> TokenUsage {
    usage.cache_creation_input_tokens.get_or_insert(0);
    usage.cache_read_input_tokens.get_or_insert(0);
    usage
}

pub(super) fn usage_from_row(row: &SqliteRow, aggregate: bool) -> TalosResult<TokenUsage> {
    let required = |col: &str| -> TalosResult<u32> {
        let raw = if aggregate {
            row.col::<Option<i64>>(col)?.unwrap_or_default()
        } else {
            row.col::<i64>(col)?
        };
        token_value(raw, col)
    };
    let optional = |col: &str| -> TalosResult<Option<u32>> {
        row.col::<Option<i64>>(col)?
            .map(|value| token_value(value, col))
            .transpose()
    };
    Ok(TokenUsage {
        input_tokens: required("input_tokens")?,
        output_tokens: required("output_tokens")?,
        total_tokens: required("total_tokens")?,
        reasoning_tokens: optional("reasoning_tokens")?,
        cache_creation_input_tokens: optional("cache_creation_input_tokens")?,
        cache_read_input_tokens: optional("cache_read_input_tokens")?,
    })
}

fn token_value(value: i64, name: &str) -> TalosResult<u32> {
    u32::try_from(value).map_err(|_| {
        TalosError::internal("Profile is outside the supported range.")
            .context(format!("profile {name} is outside the supported range"))
    })
}

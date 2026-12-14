use sqlx::SqlitePool;
use talos_error::TalosResult;
use talos_types::{ModelRef, TokenUsage};

use super::usage::{usage_from_row, USAGE_AGGREGATE_COLUMNS};
use super::{ProfileDailyUsageSummary, ProfileModelUsageSummary, ProfileUsageSummary};
use crate::sqlite_helpers::{storage_error, validate_positive_limit, SqliteRowExt};

pub(super) async fn usage_summary(
    pool: &SqlitePool,
    user_id: &str,
) -> TalosResult<ProfileUsageSummary> {
    let sql = format!(
        "SELECT COUNT(*) AS usage_count,
                COUNT(DISTINCT CASE WHEN usage_kind = 'turn' THEN session_id END) AS usage_session_count,
                {USAGE_AGGREGATE_COLUMNS},
                MIN(completed_at_ms) AS usage_started_at
         FROM profile_turn_usage
         WHERE user_id = ? AND finalized = 1"
    );
    let row = sqlx::query(&sql)
        .bind(user_id)
        .fetch_one(pool)
        .await
        .map_err(storage_error("read profile usage summary"))?;
    if row.col::<i64>("usage_count")? == 0 {
        return Ok(ProfileUsageSummary {
            usage: TokenUsage::default(),
            usage_available: false,
            usage_session_count: 0,
            usage_started_at_ms: None,
        });
    }
    Ok(ProfileUsageSummary {
        usage: usage_from_row(&row, true)?,
        usage_available: row.bool_col("usage_available")?,
        usage_session_count: row.u64_col("usage_session_count")?,
        usage_started_at_ms: row.col("usage_started_at")?,
    })
}

pub(super) async fn daily_usage(
    pool: &SqlitePool,
    user_id: &str,
    start_date: &str,
    end_date: &str,
) -> TalosResult<Vec<ProfileDailyUsageSummary>> {
    let sql = format!(
        "SELECT usage_date, {USAGE_AGGREGATE_COLUMNS}
         FROM profile_turn_usage
         WHERE user_id = ? AND finalized = 1 AND usage_date BETWEEN ? AND ?
         GROUP BY usage_date
         ORDER BY usage_date ASC"
    );
    let rows = sqlx::query(&sql)
        .bind(user_id)
        .bind(start_date)
        .bind(end_date)
        .fetch_all(pool)
        .await
        .map_err(storage_error("read profile daily usage"))?;
    rows.iter()
        .map(|row| {
            Ok(ProfileDailyUsageSummary {
                date: row.col("usage_date")?,
                usage: usage_from_row(row, true)?,
                usage_available: row.bool_col("usage_available")?,
            })
        })
        .collect()
}

pub(super) async fn model_usage(
    pool: &SqlitePool,
    user_id: &str,
    limit: usize,
) -> TalosResult<Vec<ProfileModelUsageSummary>> {
    let limit = validate_positive_limit(limit.max(1), "profile model limit")?;
    let sql = format!(
        "SELECT model_provider, model_id,
                COUNT(*) AS usage_count,
                SUM(CASE WHEN usage_kind = 'turn' THEN 1 ELSE 0 END) AS turn_count,
                {USAGE_AGGREGATE_COLUMNS}
         FROM profile_turn_usage
         WHERE user_id = ? AND finalized = 1
         GROUP BY model_provider, model_id
         ORDER BY total_tokens DESC, usage_count DESC, model_provider ASC, model_id ASC
         LIMIT ?"
    );
    let rows = sqlx::query(&sql)
        .bind(user_id)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(storage_error("read profile model usage"))?;
    rows.iter()
        .map(|row| {
            Ok(ProfileModelUsageSummary {
                model_ref: ModelRef {
                    provider: row.col("model_provider")?,
                    id: row.col("model_id")?,
                },
                turn_count: row.u64_col("turn_count")?,
                usage: usage_from_row(row, true)?,
                usage_available: row.bool_col("usage_available")?,
            })
        })
        .collect()
}

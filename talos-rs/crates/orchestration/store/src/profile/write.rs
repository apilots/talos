use talos_error::{TalosError, TalosResult};
use talos_storage::SqliteStorage;

use super::usage::{profile_usage, usage_from_row};
use super::{ModelCallUsageUpdate, ProfileUsageUpdate, TurnUsageUpdate};
use crate::sqlite_helpers::{storage_error, SqliteRowExt};

/// Routes a shared Profile usage update to its lifecycle-specific persistence path.
pub(super) async fn record_usage(
    storage: &SqliteStorage,
    update: ProfileUsageUpdate,
) -> TalosResult<()> {
    match update {
        ProfileUsageUpdate::Turn(update) => record_turn_usage(storage, update).await,
        ProfileUsageUpdate::ModelCall(update) => record_model_call_usage(storage, update).await,
    }
}

pub(super) async fn record_turn_usage(
    storage: &SqliteStorage,
    update: TurnUsageUpdate,
) -> TalosResult<()> {
    storage
        .with_write_tx(async |transaction| record_turn_usage_in(transaction, update).await)
        .await
}

pub(crate) async fn record_turn_usage_in(
    transaction: &mut sqlx::SqliteConnection,
    mut update: TurnUsageUpdate,
) -> TalosResult<()> {
    update.usage = profile_usage(update.usage);
    let existing = sqlx::query(
            "SELECT user_id, last_request_id, model_provider, model_id, input_tokens, output_tokens, total_tokens, cache_creation_input_tokens, cache_read_input_tokens, usage_available, finalized, timezone FROM turn_usage WHERE usage_kind = 'turn' AND session_id = ? AND turn_id = ?",
        )
        .bind(&update.session_id)
        .bind(&update.turn_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(storage_error("read profile turn usage"))?;

    if update.is_discarded() {
        let finalized = existing
            .as_ref()
            .map(|row| row.bool_col("finalized"))
            .transpose()?
            .unwrap_or(false);
        if !finalized {
            sqlx::query("DELETE FROM turn_usage WHERE usage_kind = 'turn' AND session_id = ? AND turn_id = ?")
                    .bind(&update.session_id)
                    .bind(&update.turn_id)
                    .execute(&mut *transaction)
                    .await
                    .map_err(storage_error("discard cancelled profile turn usage"))?;
        }
        return Ok(());
    }

    if let Some(row) = existing {
        validate_existing_turn(&row, &update)?;
        if row.col::<String>("last_request_id")? == update.request_id
            || row.bool_col("finalized")?
        {
            return Ok(());
        }

        let usage = &update.usage;
        sqlx::query(
                r#"
                UPDATE turn_usage
                SET last_request_id = ?, input_tokens = ?, output_tokens = ?, total_tokens = ?,
                    reasoning_tokens = ?, cache_creation_input_tokens = ?, cache_read_input_tokens = ?,
                    usage_available = ?, finalized = ?,
                    usage_date = CASE WHEN ? THEN ? ELSE usage_date END,
                    completed_at_ms = CASE WHEN ? THEN ? ELSE completed_at_ms END
                WHERE session_id = ? AND turn_id = ?
                "#,
            )
            .bind(&update.request_id)
            .bind(i64::from(usage.input_tokens))
            .bind(i64::from(usage.output_tokens))
            .bind(i64::from(usage.total_tokens))
            .bind(usage.reasoning_tokens.map(i64::from))
            .bind(usage.cache_creation_input_tokens.map(i64::from))
            .bind(usage.cache_read_input_tokens.map(i64::from))
            .bind(i64::from(u8::from(update.usage_available)))
            .bind(i64::from(u8::from(update.is_final())))
            .bind(update.is_final())
            .bind(&update.usage_date)
            .bind(update.is_final())
            .bind(update.completed_at_ms)
            .bind(&update.session_id)
            .bind(&update.turn_id)
            .execute(&mut *transaction)
            .await
            .map_err(storage_error("update profile turn usage"))?;
    } else {
        sqlx::query(
                r#"
                INSERT INTO turn_usage (
                    user_id, usage_kind, session_id, turn_id, last_request_id, model_provider, model_id,
                    input_tokens, output_tokens, total_tokens, reasoning_tokens,
                    cache_creation_input_tokens, cache_read_input_tokens, usage_available,
                    finalized, usage_date, timezone, completed_at_ms
                ) VALUES (?, 'turn', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&update.user_id)
            .bind(&update.session_id)
            .bind(&update.turn_id)
            .bind(&update.request_id)
            .bind(&update.model_ref.provider)
            .bind(&update.model_ref.id)
            .bind(i64::from(update.usage.input_tokens))
            .bind(i64::from(update.usage.output_tokens))
            .bind(i64::from(update.usage.total_tokens))
            .bind(update.usage.reasoning_tokens.map(i64::from))
            .bind(update.usage.cache_creation_input_tokens.map(i64::from))
            .bind(update.usage.cache_read_input_tokens.map(i64::from))
            .bind(i64::from(u8::from(update.usage_available)))
            .bind(i64::from(u8::from(update.is_final())))
            .bind(update.is_final().then_some(&update.usage_date))
            .bind(&update.timezone)
            .bind(update.is_final().then_some(update.completed_at_ms))
            .execute(&mut *transaction)
            .await
            .map_err(storage_error("insert profile turn usage"))?;
    }
    Ok(())
}

pub(super) async fn discard_turn_usage(
    storage: &SqliteStorage,
    session_id: &str,
    turn_id: &str,
) -> TalosResult<()> {
    storage
        .with_write_tx(async |transaction| {
            discard_turn_usage_in(transaction, session_id, turn_id).await
        })
        .await
}

pub(crate) async fn discard_turn_usage_in(
    transaction: &mut sqlx::SqliteConnection,
    session_id: &str,
    turn_id: &str,
) -> TalosResult<()> {
    sqlx::query(
        "DELETE FROM turn_usage WHERE usage_kind = 'turn' AND session_id = ? AND turn_id = ?",
    )
    .bind(session_id)
    .bind(turn_id)
    .execute(&mut *transaction)
    .await
    .map_err(|error| {
        storage_error("discard failed profile turn usage")(error).context("discard_turn_usage")
    })?;
    Ok(())
}

/// Inserts one finalized non-Turn model call with request-id idempotency.
async fn record_model_call_usage(
    storage: &SqliteStorage,
    update: ModelCallUsageUpdate,
) -> TalosResult<()> {
    storage
        .with_write_tx(async |transaction| record_model_call_usage_in(transaction, update).await)
        .await
}

pub(crate) async fn record_model_call_usage_in(
    transaction: &mut sqlx::SqliteConnection,
    mut update: ModelCallUsageUpdate,
) -> TalosResult<()> {
    if update.kind == talos_types::ModelUsageKind::Turn {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Turn usage requires TurnUsageUpdate".to_string(),
        ));
    }
    update.usage = profile_usage(update.usage);
    let existing = sqlx::query(
        r#"
        SELECT session_id, model_provider, model_id, input_tokens, output_tokens, total_tokens,
               reasoning_tokens, cache_creation_input_tokens, cache_read_input_tokens,
               usage_available, timezone, completed_at_ms, usage_date
        FROM turn_usage
        WHERE user_id = ? AND usage_kind = ? AND last_request_id = ?
        "#,
    )
    .bind(&update.user_id)
    .bind(update.kind.as_str())
    .bind(&update.request_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(storage_error("read profile model-call usage"))?;
    if let Some(row) = existing {
        let matches = row.col::<Option<String>>("session_id")? == update.session_id
            && row.col::<String>("model_provider")? == update.model_ref.provider
            && row.col::<String>("model_id")? == update.model_ref.id
            && usage_from_row(&row, false)? == update.usage
            && row.bool_col("usage_available")? == update.usage_available
            && row.col::<String>("timezone")? == update.timezone
            && row.col::<i64>("completed_at_ms")? == update.completed_at_ms
            && row.col::<String>("usage_date")? == update.usage_date;
        return if matches {
            Ok(())
        } else {
            Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "profile model-call usage context changed for one request".to_string(),
            ))
        };
    }

    sqlx::query(
        r#"
        INSERT INTO turn_usage (
            user_id, usage_kind, session_id, turn_id, last_request_id,
            model_provider, model_id, input_tokens, output_tokens, total_tokens, reasoning_tokens,
            cache_creation_input_tokens, cache_read_input_tokens, usage_available,
            finalized, usage_date, timezone, completed_at_ms
        ) VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?)
        "#,
    )
    .bind(&update.user_id)
    .bind(update.kind.as_str())
    .bind(&update.session_id)
    .bind(&update.request_id)
    .bind(&update.model_ref.provider)
    .bind(&update.model_ref.id)
    .bind(i64::from(update.usage.input_tokens))
    .bind(i64::from(update.usage.output_tokens))
    .bind(i64::from(update.usage.total_tokens))
    .bind(update.usage.reasoning_tokens.map(i64::from))
    .bind(update.usage.cache_creation_input_tokens.map(i64::from))
    .bind(update.usage.cache_read_input_tokens.map(i64::from))
    .bind(i64::from(u8::from(update.usage_available)))
    .bind(&update.usage_date)
    .bind(&update.timezone)
    .bind(update.completed_at_ms)
    .execute(&mut *transaction)
    .await
    .map_err(storage_error("insert profile model-call usage"))?;
    Ok(())
}

pub(super) async fn delete_finalized_before(
    storage: &SqliteStorage,
    completed_before_ms: i64,
    limit: usize,
) -> TalosResult<u64> {
    let _writer = storage.lock_writer().await;
    let limit = super::validate_positive_limit(limit, "profile usage retention batch size")?;
    let result = sqlx::query(
        r#"
        DELETE FROM turn_usage
        WHERE id IN (
            SELECT id
            FROM turn_usage
            WHERE finalized = 1 AND completed_at_ms < ?
            ORDER BY completed_at_ms ASC, id ASC
            LIMIT ?
        )
        "#,
    )
    .bind(completed_before_ms)
    .bind(limit)
    .execute(storage.pool())
    .await
    .map_err(storage_error("delete expired profile usage"))?;
    Ok(result.rows_affected())
}

fn validate_existing_turn(
    row: &sqlx::sqlite::SqliteRow,
    update: &TurnUsageUpdate,
) -> TalosResult<()> {
    let matches = row.col::<String>("user_id")? == update.user_id
        && row.col::<String>("model_provider")? == update.model_ref.provider
        && row.col::<String>("model_id")? == update.model_ref.id
        && row.col::<String>("timezone")? == update.timezone;
    if matches {
        Ok(())
    } else {
        Err(TalosError::new(
            talos_error::ErrorCode::Conflict,
            "profile turn usage context changed during a logical turn".to_string(),
        ))
    }
}

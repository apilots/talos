//! Offline conversion of released Worker facts to Turn JSONL.

use std::{borrow::Cow, path::Path};

use sqlx::{migrate::Migrator, sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use talos_agent_api::AgentEvent;
use talos_agent_store::TurnLog;
const TURN_LOG_SCHEMA_VERSION: i64 = 8;
use talos_error::{TalosError, TalosResult};

static MIGRATOR: Migrator = sqlx::migrate!("./src/legacy_execution/sqlite");

/// Run under the existing Worker namespace lock before opening its Store.
pub async fn run_worker_execution_upgrade(path: &Path) -> TalosResult<()> {
    if !path.try_exists().map_err(|error| {
        TalosError::internal_with_source("Inspect Worker execution storage.", error)
    })? {
        return Ok(());
    }
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true),
    )
    .await
    .map_err(database_error)?;
    validate_ledger(&mut connection).await?;
    let result = upgrade(&mut connection, path).await;
    let closed = connection.close().await.map_err(database_error);
    result.and(closed)
}

async fn upgrade(connection: &mut SqliteConnection, path: &Path) -> TalosResult<()> {
    let has_ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(database_error)?;
    if has_ledger {
        let version: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version),0) FROM _sqlx_migrations WHERE success=1",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(database_error)?;
        if version >= TURN_LOG_SCHEMA_VERSION {
            return MIGRATOR
                .run_direct(connection)
                .await
                .map_err(migration_error);
        }
    }
    let previous = Migrator {
        migrations: Cow::Owned(
            MIGRATOR
                .iter()
                .filter(|migration| migration.version < TURN_LOG_SCHEMA_VERSION)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    previous
        .run_direct(connection)
        .await
        .map_err(migration_error)?;
    let log = TurnLog::new(path);
    stage_turn_records(connection, log.clone()).await?;
    stage_checkpoints(connection, log).await?;
    MIGRATOR
        .run_direct(connection)
        .await
        .map_err(migration_error)
}

async fn stage_turn_records(connection: &mut SqliteConnection, log: TurnLog) -> TalosResult<()> {
    sqlx::query(
        "CREATE TEMP TABLE turn_log_upgrade
            (event_offset INTEGER PRIMARY KEY, body_offset INTEGER NOT NULL, body_bytes INTEGER NOT NULL)",
    )
    .execute(&mut *connection)
    .await
    .map_err(database_error)?;

    // Legacy facts still own the data until the last migration publishes all offsets.
    let mut after = (String::new(), -1_i64, 0_i64);
    let mut end = 0_i64;
    loop {
        let events: Vec<(String, i64, i64, String)> = sqlx::query_as(
            "SELECT session_id,generation,event_offset,event_json FROM agent_events
             WHERE (session_id,generation,event_offset) > (?,?,?)
             ORDER BY session_id,generation,event_offset LIMIT 16",
        )
        .bind(&after.0)
        .bind(after.1)
        .bind(after.2)
        .fetch_all(&mut *connection)
        .await
        .map_err(database_error)?;
        if events.is_empty() {
            return Ok(());
        }
        for group in events.chunk_by(|left, right| left.0 == right.0 && left.1 == right.1) {
            let (session, generation, _, _) = &group[0];
            if *session != after.0 || *generation != after.1 {
                end = 0;
            }
            let records = group
                .iter()
                .map(|(_, _, _, raw)| {
                    serde_json::from_str::<AgentEvent>(raw)
                        .and_then(|event| serde_json::to_vec(&event))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| {
                    TalosError::internal_with_source("Convert legacy Worker Turn fact.", error)
                })?;
            let writer = log.clone();
            let id = session.clone();
            let generation = *generation as u64;
            let ranges =
                tokio::task::spawn_blocking(move || writer.append(&id, generation, end, &records))
                    .await
                    .map_err(|error| {
                        TalosError::internal_with_source("Write upgraded Worker Turn log.", error)
                    })??;
            let mut tx = connection.begin().await.map_err(database_error)?;
            for ((_, _, event_offset, _), range) in group.iter().zip(ranges) {
                sqlx::query("INSERT INTO temp.turn_log_upgrade(event_offset,body_offset,body_bytes) VALUES (?,?,?)")
                    .bind(event_offset)
                    .bind(range.offset)
                    .bind(range.bytes)
                    .execute(&mut *tx)
                    .await
                    .map_err(database_error)?;
                end = range.offset + range.bytes + 1;
            }
            tx.commit().await.map_err(database_error)?;
            let (session, generation, offset, _) = group.last().expect("chunked rows are nonempty");
            after = (session.clone(), *generation, *offset);
        }
    }
}

async fn stage_checkpoints(connection: &mut SqliteConnection, log: TurnLog) -> TalosResult<()> {
    sqlx::query(
        "CREATE TEMP TABLE turn_checkpoint_upgrade (
            session_id TEXT NOT NULL, generation INTEGER NOT NULL, turn_id TEXT NOT NULL,
            body_offset INTEGER NOT NULL, body_bytes INTEGER NOT NULL,
            PRIMARY KEY (session_id,generation,turn_id))",
    )
    .execute(&mut *connection)
    .await
    .map_err(database_error)?;
    let mut after = (String::new(), -1_i64, String::new());
    let mut end = 0;
    loop {
        let snapshot: Option<(String, i64, String, String)> = sqlx::query_as(
            "SELECT session_id,generation,turn_id,checkpoint_json FROM turn_checkpoints
             WHERE (session_id,generation,turn_id)>(?,?,?)
             ORDER BY session_id,generation,turn_id LIMIT 1",
        )
        .bind(&after.0)
        .bind(after.1)
        .bind(&after.2)
        .fetch_optional(&mut *connection)
        .await
        .map_err(database_error)?;
        let Some((session, generation, turn, body)) = snapshot else {
            return Ok(());
        };
        if session != after.0 || generation != after.1 {
            end = sqlx::query_scalar(
                "SELECT COALESCE((SELECT u.body_offset+u.body_bytes+1
                 FROM agent_events e JOIN temp.turn_log_upgrade u ON e.event_offset=u.event_offset
                 WHERE e.session_id=? AND e.generation=? ORDER BY e.event_offset DESC LIMIT 1), 0)",
            )
            .bind(&session)
            .bind(generation)
            .fetch_one(&mut *connection)
            .await
            .map_err(database_error)?;
        }
        let checkpoint: talos_agent::AgentRunCheckpoint =
            serde_json::from_str(&body).map_err(|error| {
                TalosError::internal_with_source("Decode released Worker checkpoint.", error)
            })?;
        let record = serde_json::to_vec(&checkpoint).map_err(|error| {
            TalosError::internal_with_source("Encode upgraded Worker checkpoint.", error)
        })?;
        let writer = log.clone();
        let id = session.clone();
        let range = tokio::task::spawn_blocking(move || {
            writer.append(&id, generation as u64, end, &[record])
        })
        .await
        .map_err(|error| {
            TalosError::internal_with_source("Write upgraded Worker checkpoint.", error)
        })??
        .pop()
        .ok_or_else(|| TalosError::internal("Worker checkpoint range is missing."))?;
        sqlx::query(
            "INSERT INTO temp.turn_checkpoint_upgrade(session_id,generation,turn_id,body_offset,body_bytes)
             VALUES (?,?,?,?,?)",
        ).bind(&session).bind(generation).bind(&turn).bind(range.offset).bind(range.bytes)
        .execute(&mut *connection).await.map_err(database_error)?;
        end = range.end();
        after = (session, generation, turn);
    }
}

pub(super) fn database_error(error: sqlx::Error) -> TalosError {
    TalosError::internal_with_source("Access Worker execution upgrade state.", error)
}

fn migration_error(error: sqlx::migrate::MigrateError) -> TalosError {
    TalosError::internal_with_source("Apply Worker execution upgrade.", error)
}

#[cfg(test)]
#[path = "execution_history_tests.rs"]
mod tests;

// A migrator can fill in a missing migration before discovering a checksum
// mismatch later in the ledger. Validate the entire applied prefix first.
async fn validate_ledger(pool: &mut SqliteConnection) -> TalosResult<Option<i64>> {
    let has_ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations')",
    )
    .fetch_one(&mut *pool)
    .await
    .map_err(database_error)?;
    if !has_ledger {
        let nonempty: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT GLOB 'sqlite_*')",
        )
        .fetch_one(&mut *pool)
        .await
        .map_err(database_error)?;
        if nonempty {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Worker execution database has no migration ledger.",
            ));
        }
        return Ok(None);
    }
    let applied: Vec<(i64, i64, Vec<u8>)> =
        sqlx::query_as("SELECT version, success, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(pool)
            .await
            .map_err(database_error)?;
    let mut applied = applied.into_iter();
    let mut latest = 0;
    for m in MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
    {
        let Some((version, success, checksum)) = applied.next() else {
            break;
        };
        if version < m.version {
            return Err(ledger_error(version, "unknown"));
        }
        if version > m.version {
            return Err(ledger_error(m.version, "missing"));
        }
        if success != 1 {
            return Err(ledger_error(version, "dirty"));
        }
        if checksum != m.checksum.as_ref() {
            return Err(ledger_error(version, "checksum mismatch"));
        }
        latest = version;
    }
    if let Some((version, ..)) = applied.next() {
        return Err(ledger_error(version, "unknown"));
    }
    Ok(Some(latest))
}

fn ledger_error(version: i64, reason: &str) -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::InvalidRequest,
        format!("Worker execution storage migration {version} is {reason}."),
    )
}

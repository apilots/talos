//! Import once, then retire the source only after a committed, verifiable copy.
use super::execution_history::{database_error, run_worker_execution_upgrade};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
    Connection, SqliteConnection,
};
use std::path::Path;
use talos_agent_store::EXECUTION_SCHEMA;
use talos_error::{TalosError, TalosResult};
mod cleanup;
mod files;

pub(super) const TABLES: &[&str] = &[
    "execution_sessions",
    "turn_admissions",
    "execution_events",
    "turn_checkpoints",
    "session_history_supplements",
    "dream_formations",
    "session_title_results",
    "worktree_bindings",
    "worktree_operations",
    "agent_event_tools",
    "child_sessions",
    "child_tree_owners",
    "automation_sessions",
    "automation_definitions",
    "project_details",
    "agent_presentation",
    "session_display",
    "timeline",
    "dream_cursors",
    "handoff_receipts",
    "cleared_session_inputs",
    "turn_usage",
];

pub(super) fn legacy_table(table: &str) -> &str {
    match table {
        "execution_sessions" => "sessions",
        "execution_events" => "agent_events",
        "project_details" => "projects",
        "dream_cursors" => "session_dream_cursors",
        "turn_usage" => "profile_turn_usage",
        _ => table,
    }
}

pub async fn prepare_execution_database(path: &Path) -> TalosResult<()> {
    let catalog = path.with_file_name("worker-files.sqlite");
    let legacy = cleanup::LegacyExecution::acquire(path, &catalog)?;
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal),
    )
    .await
    .map_err(database_error)?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut db)
        .await
        .map_err(database_error)?;
    match version {
        0 => {
            let source = match &legacy {
                Some(legacy) => legacy.import_source()?,
                None => None,
            };
            install(&mut db, source).await?;
        }
        // Only phase 2 proves that the source was copied before a crash.
        2 => (),
        1 => {
            if let Some(legacy) = &legacy {
                legacy.ensure_no_source()?;
            }
        }
        _ => {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Unknown execution schema version.",
            ))
        }
    }
    files::upgrade(&mut db, &catalog).await?;
    if let Some(legacy) = legacy {
        legacy.verify_and_remove(&mut db).await?;
    }
    if version != 1 {
        sqlx::query("PRAGMA user_version=1")
            .execute(&mut db)
            .await
            .map_err(database_error)?;
    }
    db.close().await.map_err(database_error)
}

async fn install(db: &mut SqliteConnection, source: Option<&Path>) -> TalosResult<()> {
    if let Some(source) = source {
        run_worker_execution_upgrade(source).await?;
        sqlx::query("ATTACH DATABASE ? AS prior")
            .bind(
                source
                    .to_str()
                    .ok_or_else(|| TalosError::internal("Invalid journal path."))?,
            )
            .execute(&mut *db)
            .await
            .map_err(database_error)?;
    }
    let mut tx = db.begin().await.map_err(database_error)?;
    sqlx::Executor::execute(&mut *tx, EXECUTION_SCHEMA)
        .await
        .map_err(database_error)?;
    if source.is_some() {
        // Append triggers must not assign new public positions to imported events.

        for &table in TABLES {
            let old = legacy_table(table);
            // Copy only writable columns. SQLite recomputes virtual columns from the body.
            let columns: String = sqlx::query_scalar(
                "SELECT group_concat(name, ',') FROM pragma_table_info(?, 'main')",
            )
            .bind(table)
            .fetch_one(&mut *tx)
            .await
            .map_err(database_error)?;
            sqlx::query(&format!(
                "INSERT INTO main.{table} ({columns}) SELECT {columns} FROM prior.{old}"
            ))
            .execute(&mut *tx)
            .await
            .map_err(database_error)?;
            sqlx::query("DELETE FROM main.sqlite_sequence WHERE name=?")
                .bind(table)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            sqlx::query("INSERT INTO main.sqlite_sequence(name,seq) SELECT ?,seq FROM prior.sqlite_sequence WHERE name=?")
                .bind(table).bind(old).execute(&mut *tx).await.map_err(database_error)?;
        }
    }
    sqlx::Executor::execute(&mut *tx, talos_agent_store::EXECUTION_ACTIVATION)
        .await
        .map_err(database_error)?;
    sqlx::query("PRAGMA user_version=2")
        .execute(&mut *tx)
        .await
        .map_err(database_error)?;
    tx.commit().await.map_err(database_error)?;
    if source.is_some() {
        sqlx::query("DETACH DATABASE prior")
            .execute(&mut *db)
            .await
            .map_err(database_error)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "shared_database_tests.rs"]
mod tests;

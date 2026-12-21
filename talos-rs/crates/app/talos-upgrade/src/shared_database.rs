//! Install execution tables once under the Worker startup lease. The Server
//! SQLx ledger remains independent, including on a Worker-only Computer.
use super::execution_history::{database_error, run_worker_execution_upgrade};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode},
    Connection, SqliteConnection,
};
use std::path::Path;
use talos_agent_store::EXECUTION_SCHEMA;
use talos_error::{TalosError, TalosResult};

pub async fn prepare_execution_database(path: &Path) -> TalosResult<()> {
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
        1 => return Ok(()),
        0 => (),
        _ => {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Unknown execution schema version.",
            ))
        }
    }
    let source = path.with_file_name("worker").join("execution.sqlite");
    let import = source
        .try_exists()
        .map_err(|error| TalosError::internal_with_source("Inspect legacy journal.", error))?;
    if import {
        run_worker_execution_upgrade(&source).await?;
        sqlx::query("ATTACH DATABASE ? AS prior")
            .bind(
                source
                    .to_str()
                    .ok_or_else(|| TalosError::internal("Invalid journal path."))?,
            )
            .execute(&mut db)
            .await
            .map_err(database_error)?;
    }
    let mut tx = db.begin().await.map_err(database_error)?;
    sqlx::Executor::execute(&mut *tx, EXECUTION_SCHEMA)
        .await
        .map_err(database_error)?;
    if import {
        // Append triggers must not assign new public positions to imported events.

        for table in [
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
        ] {
            let old = match table {
                "execution_sessions" => "sessions",
                "execution_events" => "agent_events",
                "project_details" => "projects",
                "dream_cursors" => "session_dream_cursors",
                "turn_usage" => "profile_turn_usage",
                _ => table,
            };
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
    tx.commit().await.map_err(database_error)
}

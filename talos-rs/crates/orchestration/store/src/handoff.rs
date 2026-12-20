//! One-time export at the last schema version that still has the source columns.
use super::migration::apply_migration_error;
use crate::sqlite_helpers::StorageRowExt;
use sqlx::{migrate::Migrator, SqliteConnection};
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;

pub(crate) async fn stage(db: &mut SqliteConnection, all: &Migrator) -> TalosResult<()> {
    if !all.iter().any(|m| m.version == 202612200017) {
        return Ok(());
    }
    let ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='_sqlx_migrations')",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(apply_migration_error)?;
    let version: i64 = if ledger {
        sqlx::query_scalar("SELECT coalesce(max(version),0) FROM _sqlx_migrations WHERE success")
            .fetch_one(&mut *db)
            .await
            .map_err(apply_migration_error)?
    } else {
        0
    };
    if version >= 202612200017 {
        let queued: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='pending_handoffs')",
        )
        .fetch_one(&mut *db)
        .await
        .map_err(apply_migration_error)?;
        if !queued {
            return Ok(());
        }
    }
    if version < 202612200012 {
        Migrator {
            migrations: std::borrow::Cow::Owned(
                all.iter()
                    .filter(|m| m.version <= 202612200012)
                    .cloned()
                    .collect(),
            ),
            ..Migrator::DEFAULT
        }
        .run_direct(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    }
    for (until, sql) in [
        (202612200017, include_str!("handoff/create.sql")),
        (202612200017, include_str!("handoff/tree.sql")),
        (202612200013, include_str!("handoff/bindings.sql")),
        (202612200015, include_str!("handoff/memory.sql")),
        (202612200016, include_str!("handoff/dream.sql")),
    ] {
        if version < until {
            sqlx::Executor::execute(&mut *db, sql)
                .await
                .map_err(apply_migration_error)?;
        }
    }
    let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pending_handoffs)")
        .fetch_one(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    let sql = if pending {
        include_str!("handoff/guard.sql")
    } else {
        include_str!("handoff/cleanup.sql")
    };
    sqlx::Executor::execute(&mut *db, sql)
        .await
        .map_err(apply_migration_error)?;
    Ok(())
}

pub(crate) async fn deliver(
    storage: &dyn Storage,
    owner: &str,
    node: &str,
    worker: &dyn agent_protocol::WorkerEnvironment,
) -> TalosResult<()> {
    if node.is_empty() || owner.is_empty() {
        return Err(TalosError::authorization_denied());
    }
    loop {
        let Some(row) = storage
            .query(
                "SELECT receipt,kind,resource,payload FROM pending_handoffs
            WHERE owner=? AND node=? ORDER BY rowid LIMIT 1",
                &[owner, node],
            )
            .await?
            .into_iter()
            .next()
        else {
            return Ok(());
        };
        let receipt = row.req_str("receipt", "Missing handoff receipt")?;
        let batch = agent_protocol::HandoffBatch {
            receipt: receipt.clone(),
            kind: row.req_str("kind", "Missing handoff kind")?,
            resource_id: row.req_str("resource", "Missing handoff resource")?,
            payload: row.req_str("payload", "Missing handoff payload")?,
        };
        let result = worker
            .import_handoff(
                agent_protocol::WorkerEnvironmentContext {
                    user_id: owner.into(),
                    username: None,
                    workspace_id: None,
                },
                batch,
            )
            .await?;
        if result.receipt != receipt {
            return Err(TalosError::internal(
                "Missing Worker handoff acknowledgement.",
            ));
        }
        storage
            .execute(
                "DELETE FROM pending_handoffs WHERE receipt=? AND owner=? AND node=?",
                &[&receipt, owner, node],
            )
            .await?;
    }
}

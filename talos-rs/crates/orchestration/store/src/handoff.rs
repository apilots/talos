//! One-time export at the last schema version that still has the source columns.
use super::migration::apply_migration_error;
use crate::sqlite_helpers::{StorageRowExt, StorageTxQueryExt};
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
    sqlx::query("DELETE FROM pending_handoffs WHERE kind='agent' AND EXISTS(
        SELECT 1 FROM computer_deletions WHERE owner_user_id=pending_handoffs.owner AND node_id=pending_handoffs.node)")
        .execute(&mut *db).await.map_err(apply_migration_error)?;
    let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pending_handoffs)")
        .fetch_one(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    if pending && version < 202612200019 && all.iter().any(|m| m.version == 202612200019) {
        sqlx::query(
            "CREATE TEMP TABLE legacy_profile_messages AS
            SELECT resource AS session_id, json_extract(payload,'$.count') AS messages
            FROM pending_handoffs WHERE kind='session' AND json_extract(payload,'$.count')>0",
        )
        .execute(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    }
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

// Acknowledge the previous import and read the next job under the same writer
// lock. Never hold that lock across Worker I/O. Concurrent dispatchers may
// return the same durable receipt after another dispatcher drained the table.
async fn next(
    storage: &dyn Storage,
    owner: &str,
    node: &str,
    ack: Option<&str>,
) -> TalosResult<(Option<talos_storage::Row>, bool)> {
    let mut tx = storage.begin_transaction().await?;
    if !tx
        .exists(
            "SELECT 1 FROM sqlite_master WHERE name='pending_handoffs'",
            &[],
        )
        .await?
    {
        tx.commit().await?;
        return Ok((None, false));
    }
    if let Some(receipt) = ack {
        tx.execute(
            "DELETE FROM pending_handoffs WHERE receipt=? AND owner=? AND node=?",
            &[receipt, owner, node],
        )
        .await?;
    }
    let row = tx
        .query(
            "SELECT receipt,kind,resource,payload FROM pending_handoffs
            WHERE owner=? AND node=? ORDER BY rowid LIMIT 1",
            &[owner, node],
        )
        .await?
        .pop();
    let pending = row.is_some()
        || tx
            .exists("SELECT 1 FROM pending_handoffs LIMIT 1", &[])
            .await?;
    if !pending {
        tx.execute(include_str!("handoff/cleanup.sql"), &[]).await?;
    }
    tx.commit().await?;
    Ok((row, pending))
}

pub(crate) async fn deliver(
    storage: &dyn Storage,
    owner: &str,
    node: &str,
    worker: &dyn agent_protocol::WorkerEnvironment,
) -> TalosResult<bool> {
    if node.is_empty() || owner.is_empty() {
        return Err(TalosError::authorization_denied());
    }
    let mut ack: Option<String> = None;
    loop {
        let (row, pending) = next(storage, owner, node, ack.as_deref()).await?;
        let Some(row) = row else { return Ok(pending) };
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
        ack = Some(receipt);
    }
}

#[cfg(test)]
#[tokio::test]
async fn last_ack_retires_the_queue_even_with_a_late_duplicate() {
    let storage = crate::sqlite_helpers::in_memory_sqlite().await.unwrap();
    storage
        .execute(include_str!("handoff/create.sql"), &[])
        .await
        .unwrap();
    storage
        .execute(include_str!("handoff/guard.sql"), &[])
        .await
        .unwrap();
    storage
        .execute(
            "INSERT INTO pending_handoffs VALUES('r','owner','node','session','id','{}')",
            &[],
        )
        .await
        .unwrap();
    let (row, pending) = next(&storage, "other", "node", Some("r")).await.unwrap();
    assert!(row.is_none() && pending);
    assert!(next(&storage, "owner", "node", None)
        .await
        .unwrap()
        .0
        .is_some());
    for _ in 0..2 {
        assert!(!next(&storage, "owner", "node", Some("r")).await.unwrap().1);
    }
    assert!(storage.query("SELECT name FROM sqlite_master WHERE name='pending_handoffs' OR name LIKE 'protect_pending_%'", &[]).await.unwrap().is_empty());
}

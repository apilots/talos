//! One-time export at the last schema version that still has the source columns.
use super::migration::apply_migration_error;
use crate::sqlite_helpers::{StorageRowExt, StorageTxQueryExt};
use sqlx::{migrate::Migrator, SqliteConnection};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::Storage;

pub(crate) async fn stage(
    db: &mut SqliteConnection,
    all: &Migrator,
    version: i64,
) -> TalosResult<()> {
    if !all.iter().any(|m| m.version == 202612200017) {
        return Ok(());
    }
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
    // These rows have no verified destination. The transaction rolls back to
    // the old schema so its own repair tool can still read the original data.
    if version < 202612200013 {
        let unresolved: Option<String> = sqlx::query_scalar(
            "SELECT kind FROM session_transfers WHERE kind IN ('archive','unbound') LIMIT 1",
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(apply_migration_error)?;
        if let Some(kind) = unresolved {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                if kind == "archive" {
                    "Back up the database and run the previous release's 0.1.8 history repair before upgrading."
                } else {
                    "Back up the database and restore missing Session bindings for orphaned events from a verified backup before upgrading."
                },
            ));
        }
    }
    // Retry unresolved journals after restart, including restored Worker backups.
    sqlx::query("UPDATE pending_handoffs SET kind='timeline' WHERE kind='blocked_timeline'")
        .execute(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    let deletion_source = if version >= 202612200030 {
        "agent_nodes WHERE revoked<>0 AND"
    } else {
        "computer_deletions WHERE"
    };
    sqlx::query(&format!("DELETE FROM pending_handoffs WHERE kind='agent' AND EXISTS(
        SELECT 1 FROM {deletion_source} owner_user_id=pending_handoffs.owner AND node_id=pending_handoffs.node)"))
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
    let sql = if pending && version >= 202612200030 {
        include_str!("handoff/guard.sql")
    } else if pending {
        include_str!("handoff/guard_legacy.sql")
    } else {
        include_str!("handoff/cleanup.sql")
    };
    sqlx::Executor::execute(&mut *db, sql)
        .await
        .map_err(apply_migration_error)?;
    Ok(())
}

/// Reinstall the pending-handoff guards after the Computer revocation table changes.
pub(crate) async fn finish_revocation_migration(db: &mut SqliteConnection) -> TalosResult<()> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='pending_handoffs')",
    )
    .fetch_one(&mut *db)
    .await
    .map_err(apply_migration_error)?;
    if pending {
        sqlx::Executor::execute(&mut *db, include_str!("handoff/guard.sql"))
            .await
            .map_err(apply_migration_error)?;
    }
    Ok(())
}

/// Stage the last execution-owned fields before the routing-only schema lands.
pub(crate) async fn stage_execution(
    db: &mut SqliteConnection,
    all: &Migrator,
    version: i64,
) -> TalosResult<()> {
    if version >= 202612200032 || !all.iter().any(|m| m.version == 202612200032) {
        return Ok(());
    }
    Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|m| m.version < 202612200032)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    }
    .run_direct(&mut *db)
    .await
    .map_err(apply_migration_error)?;
    sqlx::Executor::execute(&mut *db, include_str!("handoff/execution.sql"))
        .await
        .map_err(apply_migration_error)?;
    let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pending_handoffs)")
        .fetch_one(&mut *db)
        .await
        .map_err(apply_migration_error)?;
    if !pending {
        sqlx::Executor::execute(&mut *db, include_str!("handoff/cleanup.sql"))
            .await
            .map_err(apply_migration_error)?;
    }
    Ok(())
}

pub(crate) async fn ensure_available(storage: &dyn Storage, id: &str) -> TalosResult<()> {
    let mut tx = storage.begin_read_transaction().await?;
    if tx
        .exists(
            "SELECT 1 FROM sqlite_master WHERE name='pending_handoffs'",
            &[],
        )
        .await?
        && tx
            .exists(
                "SELECT 1 FROM pending_handoffs WHERE resource=? AND kind='blocked_timeline'",
                &[id],
            )
            .await?
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Session history requires the original Worker journal.",
        ));
    }
    tx.commit().await
}

enum Outcome {
    Imported(String),
    Blocked(String),
}

// Record the previous outcome and read the next job under the same writer
// lock. Never hold that lock across Worker I/O. Concurrent dispatchers may
// return the same durable receipt after another dispatcher drained the table.
async fn next(
    storage: &dyn Storage,
    owner: &str,
    node: &str,
    previous: Option<Outcome>,
) -> TalosResult<(Option<talos_storage::Row>, bool)> {
    // A pending import on an offline Computer must not serialize unrelated reads.
    let mut tx = if previous.is_some() {
        storage.begin_transaction().await?
    } else {
        storage.begin_read_transaction().await?
    };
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
    if let Some(Outcome::Imported(receipt)) = &previous {
        tx.execute(
            "DELETE FROM pending_handoffs WHERE receipt=? AND owner=? AND node=?",
            &[receipt, owner, node],
        )
        .await?;
    }
    if let Some(Outcome::Blocked(receipt)) = &previous {
        tx.execute("UPDATE pending_handoffs SET kind='blocked_timeline' WHERE receipt=? AND owner=? AND node=? AND kind='timeline'",
            &[receipt, owner, node]).await?;
    }
    let row = tx
        .query(
            "SELECT receipt,kind,resource,payload FROM pending_handoffs p
            WHERE owner=? AND node=? AND (kind IN ('project','agent') OR NOT EXISTS(
                SELECT 1 FROM pending_handoffs b WHERE b.kind='blocked_timeline'
                AND b.resource=p.resource AND b.owner=p.owner AND b.node=p.node))
            ORDER BY rowid LIMIT 1",
            &[owner, node],
        )
        .await?
        .pop();
    let pending = row.is_some()
        || tx
            .exists("SELECT 1 FROM pending_handoffs LIMIT 1", &[])
            .await?;
    if !pending {
        if previous.is_none() {
            // A deletion trigger drained the last binding. The queue only shrinks
            // after startup, and another reader may have retired it already.
            tx.commit().await?;
            tx = storage.begin_transaction().await?;
        }
        tx.execute(include_str!("handoff/cleanup.sql"), &[]).await?;
    }
    tx.commit().await?;
    Ok((row, pending))
}

pub(crate) async fn deliver<'a>(
    storage: &dyn Storage,
    owner: &str,
    node: &str,
    import: impl Fn(
        agent_protocol::HandoffBatch,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<agent_protocol::HandoffReceipt>>,
) -> TalosResult<bool> {
    if node.is_empty() || owner.is_empty() {
        return Err(TalosError::authorization_denied());
    }
    let mut previous = None;
    loop {
        let (row, pending) = next(storage, owner, node, previous).await?;
        let Some(row) = row else { return Ok(pending) };
        let receipt = row.req_str("receipt", "Missing handoff receipt")?;
        let batch = agent_protocol::HandoffBatch {
            receipt: receipt.clone(),
            kind: row.req_str("kind", "Missing handoff kind")?,
            resource_id: row.req_str("resource", "Missing handoff resource")?,
            payload: row.req_str("payload", "Missing handoff payload")?,
        };
        // Missing admissions cannot be reconstructed from event bodies. Keep
        // the receipt, payload and dependent batches until the journal matches.
        let timeline = batch.kind == "timeline";
        let result = match import(batch).await {
            Err(error) if timeline && error.is_code(ErrorCode::Conflict) => {
                previous = Some(Outcome::Blocked(receipt));
                continue;
            }
            result => result?,
        };
        if result.receipt != receipt {
            return Err(TalosError::internal(
                "Missing Worker handoff acknowledgement.",
            ));
        }
        previous = Some(Outcome::Imported(receipt));
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;

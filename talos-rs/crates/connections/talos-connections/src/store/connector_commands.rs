//! Durable command high-water marks and retirement tombstones for the negotiated connector protocol.
//! No credential, proof or Host token is persisted here.
use super::{ConnectionsStore, StoredRouteBinding};
use sqlx::SqliteConnection;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::storage_error;
use talos_types::computer_routes::{ConnectorCommand, ConnectorCommandAction};

const MAX_RESTORED_TOMBSTONES: i64 = 64;

const COMMAND_JOURNAL_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS computer_connector_commands (
    node_id TEXT PRIMARY KEY NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>0),
    allocation_id TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation>0),
    retired_through INTEGER NOT NULL DEFAULT 0,
    stopped INTEGER NOT NULL DEFAULT 0 CHECK(stopped IN (0,1)));
CREATE TABLE IF NOT EXISTS computer_connector_tombstones (
    node_id TEXT NOT NULL,
    allocation_id TEXT NOT NULL,
    retired_through INTEGER NOT NULL CHECK(retired_through > 0),
    epoch INTEGER NOT NULL CHECK(epoch > 0),
    PRIMARY KEY (node_id, allocation_id)
) WITHOUT ROWID;";

pub(super) async fn migrate(conn: &mut SqliteConnection) -> TalosResult<()> {
    sqlx::raw_sql(COMMAND_JOURNAL_SCHEMA)
        .execute(conn)
        .await
        .map_err(storage_error("initialize connector command journal"))?;
    Ok(())
}

#[derive(Default, Clone)]
pub(crate) struct CommandCheckpoint {
    pub epoch: u64,
    pub generation: u64,
    pub retired_through: u64,
    pub stopped: bool,
    pub tombstones: Vec<(String, u64)>,
}

impl ConnectionsStore {
    async fn load_tombstones(&self, node_id: &str) -> TalosResult<Vec<(String, u64)>> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT allocation_id, retired_through FROM computer_connector_tombstones \
             WHERE node_id = ? ORDER BY epoch DESC LIMIT ?",
        )
        .bind(node_id)
        .bind(MAX_RESTORED_TOMBSTONES)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error("read connector tombstones"))?;
        Ok(rows
            .into_iter()
            .filter_map(|(alloc, rev)| u64::try_from(rev).ok().map(|r| (alloc, r)))
            .collect())
    }

    pub(crate) async fn orphan_command_checkpoint(
        &self,
        node_id: &str,
    ) -> TalosResult<CommandCheckpoint> {
        let epoch: Option<i64> =
            sqlx::query_scalar("SELECT epoch FROM computer_connector_commands WHERE node_id = ?")
                .bind(node_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage_error("read orphan connector checkpoint"))?;
        let tombstones = self.load_tombstones(node_id).await?;
        Ok(CommandCheckpoint {
            epoch: epoch.and_then(|e| u64::try_from(e).ok()).unwrap_or(0),
            tombstones,
            ..Default::default()
        })
    }

    pub(crate) async fn command_checkpoint(
        &self,
        b: &StoredRouteBinding,
    ) -> TalosResult<CommandCheckpoint> {
        let row: Option<(i64, String, i64, i64, bool)> = sqlx::query_as(
            "SELECT epoch,allocation_id,generation,retired_through,stopped FROM computer_connector_commands WHERE node_id=?",
        )
        .bind(&b.node_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read connector checkpoint"))?;
        let tombstones = self.load_tombstones(&b.node_id).await?;
        let exact_tombstone: u64 = sqlx::query_scalar::<_, i64>(
            "SELECT retired_through FROM computer_connector_tombstones \
             WHERE node_id = ? AND allocation_id = ?",
        )
        .bind(&b.node_id)
        .bind(&b.allocation_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error("read allocation connector tombstone"))?
        .and_then(|r| u64::try_from(r).ok())
        .unwrap_or(0);
        let Some((epoch, allocation, generation, retired, stopped)) = row else {
            return Ok(CommandCheckpoint {
                generation: b.revision,
                retired_through: exact_tombstone,
                tombstones,
                ..Default::default()
            });
        };
        let same = allocation == b.allocation_id;
        let cmd_retired = if same {
            u64::try_from(retired).unwrap_or(0)
        } else {
            0
        };
        Ok(CommandCheckpoint {
            epoch: u64::try_from(epoch).unwrap_or(0),
            generation: if same {
                u64::try_from(generation).unwrap_or(b.revision)
            } else {
                b.revision
            },
            retired_through: cmd_retired.max(exact_tombstone),
            stopped: stopped && same,
            tombstones,
        })
    }

    pub(crate) async fn save_command(
        &self,
        node: &str,
        owner_user_id: &str,
        cmd: &ConnectorCommand,
    ) -> TalosResult<()> {
        let epoch = i64::try_from(cmd.command_epoch)
            .map_err(|_| TalosError::new(ErrorCode::Conflict, "Connector epoch exhausted."))?;
        let revision = i64::try_from(cmd.binding_revision)
            .map_err(|_| TalosError::new(ErrorCode::Conflict, "Connector revision exhausted."))?;
        let generation = i64::try_from(cmd.allocation_generation)
            .map_err(|_| TalosError::new(ErrorCode::Conflict, "Connector generation exhausted."))?;
        if epoch <= 0 || revision <= 0 || generation <= 0 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Connector command fence values must be positive.",
            ));
        }

        let mut conn = self.begin_route_mutation().await?;
        save_command_tx(
            &mut conn,
            node,
            owner_user_id,
            cmd,
            epoch,
            revision,
            generation,
        )
        .await?;
        conn.commit()
            .await
            .map_err(storage_error("commit connector command transaction"))?;
        Ok(())
    }

    // Called only after the exact Stop ACK, while issuance remains fenced. An
    // unlink or other forced cleanup always wins over retaining this slot.
    pub(crate) async fn retain_stopped(
        &self,
        b: &StoredRouteBinding,
        now: i64,
    ) -> TalosResult<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(storage_error("begin connector stop"))?;
        let done = sqlx::query(
            "UPDATE computer_route_cleanup_jobs SET state='completed',updated_at=?
            WHERE node_id=? AND allocation_id=? AND revision=? AND state='draining_host'
              AND reason IN ('planned_shutdown','idle_experiment')",
        )
        .bind(now)
        .bind(&b.node_id)
        .bind(&b.allocation_id)
        .bind(b.revision as i64)
        .execute(&mut *tx)
        .await
        .map_err(storage_error("finish retained connector stop"))?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        let stopped=sqlx::query("UPDATE computer_connector_commands SET stopped=1 WHERE node_id=? AND allocation_id=? AND retired_through=?")
            .bind(&b.node_id).bind(&b.allocation_id).bind(b.revision as i64)
            .execute(&mut *tx).await.map_err(storage_error("retain stopped allocation"))?;
        let changed=sqlx::query("UPDATE computer_route_bindings SET state='starting', updated_at=?,connector_incarnation=NULL,
            disconnected_since=?,last_activity_at=NULL WHERE node_id=? AND allocation_id=? AND revision=? AND state='draining'
              AND active_work_count=0 AND pending_work_count=0")
            .bind(now).bind(now).bind(&b.node_id).bind(&b.allocation_id).bind(b.revision as i64)
            .execute(&mut *tx).await.map_err(storage_error("unpublish stopped connector"))?;
        if changed.rows_affected() != 1 || stopped.rows_affected() != 1 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Connector stop was superseded.",
            ));
        }
        tx.commit()
            .await
            .map_err(storage_error("commit connector stop"))?;
        Ok(true)
    }

    pub(crate) async fn reactivate_connector(
        &self,
        b: &StoredRouteBinding,
        now: i64,
    ) -> TalosResult<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(storage_error("begin connector restart"))?;
        let live=sqlx::query("UPDATE computer_connector_commands SET stopped=0 WHERE node_id=? AND allocation_id=? AND stopped=1 AND retired_through=?")
            .bind(&b.node_id).bind(&b.allocation_id).bind(b.revision as i64)
            .execute(&mut *tx).await.map_err(storage_error("resume retained allocation"))?;
        if live.rows_affected() != 1 {
            return Ok(false);
        }
        let changed=sqlx::query("UPDATE computer_route_bindings SET revision=revision+1,updated_at=?,disconnected_since=NULL,
            reopen_requested=0,activity_generation=0,last_connected_at=NULL,created_at=? WHERE node_id=? AND owner_user_id=?
            AND allocation_id=? AND revision=? AND state='starting' AND revision<9223372036854775807
            AND NOT EXISTS (SELECT 1 FROM computer_route_cleanup_jobs WHERE node_id=? AND state NOT IN ('completed','cancelled'))")
            .bind(now).bind(now).bind(&b.node_id).bind(&b.owner_user_id).bind(&b.allocation_id).bind(b.revision as i64)
            .bind(&b.node_id).execute(&mut *tx).await.map_err(storage_error("restart retained connector"))?;
        if changed.rows_affected() != 1 {
            return Ok(false);
        }
        tx.commit()
            .await
            .map_err(storage_error("commit connector restart"))?;
        Ok(true)
    }
}

async fn save_command_tx(
    conn: &mut SqliteConnection,
    node: &str,
    owner_user_id: &str,
    cmd: &ConnectorCommand,
    epoch: i64,
    revision: i64,
    generation: i64,
) -> TalosResult<()> {
    let binding: Option<(String, String, i64, String)> = sqlx::query_as(
        "SELECT owner_user_id, allocation_id, revision, state \
         FROM computer_route_bindings WHERE node_id = ?",
    )
    .bind(node)
    .fetch_optional(&mut *conn)
    .await
    .map_err(storage_error("read route binding for connector command"))?;

    let exact_binding_state = binding
        .as_ref()
        .filter(|(b_owner, b_alloc, b_rev, _)| {
            b_owner == owner_user_id && b_alloc == &cmd.allocation_id && *b_rev == revision
        })
        .map(|(_, _, _, state)| state.as_str());

    match (cmd.action, exact_binding_state) {
        (ConnectorCommandAction::Stop, Some("draining" | "retired")) => {
            let saved = sqlx::query(
                "INSERT INTO computer_connector_commands \
                 (node_id, epoch, allocation_id, generation, retired_through, stopped) \
                 VALUES (?, ?, ?, ?, ?, 0) \
                 ON CONFLICT(node_id) DO UPDATE SET \
                     epoch = excluded.epoch, \
                     allocation_id = excluded.allocation_id, \
                     generation = excluded.generation, \
                     retired_through = CASE \
                         WHEN allocation_id = excluded.allocation_id \
                         THEN MAX(retired_through, excluded.retired_through) \
                         ELSE excluded.retired_through \
                     END, \
                     stopped = CASE \
                         WHEN allocation_id = excluded.allocation_id THEN stopped \
                         ELSE 0 \
                     END \
                 WHERE epoch < excluded.epoch",
            )
            .bind(node)
            .bind(epoch)
            .bind(&cmd.allocation_id)
            .bind(generation)
            .bind(revision)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("persist connector stop command"))?;
            if saved.rows_affected() != 1 {
                return Err(superseded_command());
            }
            upsert_tombstone(conn, node, &cmd.allocation_id, revision, epoch).await?;
            Ok(())
        }
        (ConnectorCommandAction::Stop, Some(_)) => Err(superseded_command()),
        (ConnectorCommandAction::Stop, None) => {
            // Verified orphan retirement: only allowed when no non-retired binding
            // exists for this node and the node is live for the verified owner.
            // Never allows a stale Stop to affect a live replacement allocation.
            if binding
                .as_ref()
                .is_some_and(|(_, _, _, state)| state != "retired")
            {
                return Err(superseded_command());
            }
            let live_owner_node: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM agent_nodes \
                 WHERE node_id = ? AND owner_user_id = ? AND revoked = 0)",
            )
            .bind(node)
            .bind(owner_user_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(storage_error("verify Computer owner for orphan stop"))?;
            if !live_owner_node {
                return Err(superseded_command());
            }
            let saved = sqlx::query(
                "INSERT INTO computer_connector_commands \
                 (node_id, epoch, allocation_id, generation, retired_through, stopped) \
                 VALUES (?, ?, ?, ?, ?, 0) \
                 ON CONFLICT(node_id) DO UPDATE SET \
                     epoch = excluded.epoch, \
                     retired_through = CASE \
                         WHEN allocation_id = excluded.allocation_id \
                         THEN MAX(retired_through, excluded.retired_through) \
                         ELSE retired_through \
                     END \
                 WHERE epoch < excluded.epoch",
            )
            .bind(node)
            .bind(epoch)
            .bind(&cmd.allocation_id)
            .bind(generation)
            .bind(revision)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("persist orphan connector stop command"))?;
            if saved.rows_affected() != 1 {
                return Err(superseded_command());
            }
            upsert_tombstone(conn, node, &cmd.allocation_id, revision, epoch).await?;
            Ok(())
        }
        (_, Some(state)) if state != "retired" => {
            let tombstoned: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM computer_connector_tombstones \
                 WHERE node_id = ? AND allocation_id = ? AND retired_through >= ?)",
            )
            .bind(node)
            .bind(&cmd.allocation_id)
            .bind(revision)
            .fetch_one(&mut *conn)
            .await
            .map_err(storage_error("check connector tombstone"))?;
            if tombstoned {
                return Err(superseded_command());
            }
            let saved = sqlx::query(
                "INSERT INTO computer_connector_commands \
                 (node_id, epoch, allocation_id, generation, retired_through, stopped) \
                 VALUES (?, ?, ?, ?, 0, 0) \
                 ON CONFLICT(node_id) DO UPDATE SET \
                     epoch = excluded.epoch, \
                     allocation_id = excluded.allocation_id, \
                     generation = excluded.generation, \
                     retired_through = CASE \
                         WHEN allocation_id = excluded.allocation_id THEN retired_through \
                         ELSE 0 \
                     END, \
                     stopped = CASE \
                         WHEN allocation_id = excluded.allocation_id THEN stopped \
                         ELSE 0 \
                     END \
                 WHERE epoch < excluded.epoch \
                   AND (allocation_id <> excluded.allocation_id OR retired_through < ?)",
            )
            .bind(node)
            .bind(epoch)
            .bind(&cmd.allocation_id)
            .bind(generation)
            .bind(revision)
            .execute(&mut *conn)
            .await
            .map_err(storage_error("persist connector command"))?;
            if saved.rows_affected() != 1 {
                return Err(superseded_command());
            }
            Ok(())
        }
        _ => Err(superseded_command()),
    }
}

async fn upsert_tombstone(
    conn: &mut SqliteConnection,
    node: &str,
    allocation_id: &str,
    revision: i64,
    epoch: i64,
) -> TalosResult<()> {
    sqlx::query(
        "INSERT INTO computer_connector_tombstones (node_id, allocation_id, retired_through, epoch) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(node_id, allocation_id) DO UPDATE SET \
             retired_through = MAX(retired_through, excluded.retired_through), \
             epoch = MAX(epoch, excluded.epoch)",
    )
    .bind(node)
    .bind(allocation_id)
    .bind(revision)
    .bind(epoch)
    .execute(&mut *conn)
    .await
    .map_err(storage_error("persist connector tombstone"))?;
    Ok(())
}

fn superseded_command() -> TalosError {
    TalosError::new(ErrorCode::Conflict, "Connector command was superseded.")
}

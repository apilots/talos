//! Durable command high-water marks for the negotiated connector protocol.
//! No credential, proof or Host token is persisted here.
use super::{ConnectionsStore, StoredRouteBinding};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::storage_error;
use talos_types::computer_routes::{ConnectorCommand, ConnectorCommandAction};

pub(super) const CREATE_COMMAND_JOURNAL: &str =
    "CREATE TABLE IF NOT EXISTS computer_connector_commands (
    node_id TEXT PRIMARY KEY NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>0),
    allocation_id TEXT NOT NULL, generation INTEGER NOT NULL CHECK(generation>0),
    retired_through INTEGER NOT NULL DEFAULT 0,
    stopped INTEGER NOT NULL DEFAULT 0 CHECK(stopped IN (0,1)))";

#[derive(Default, Clone)]
pub(crate) struct CommandCheckpoint {
    pub epoch: u64,
    pub generation: u64,
    pub retired_through: u64,
    pub stopped: bool,
}

impl ConnectionsStore {
    pub(crate) async fn command_checkpoint(
        &self,
        b: &StoredRouteBinding,
    ) -> TalosResult<CommandCheckpoint> {
        let row:Option<(i64,String,i64,i64,bool)>=sqlx::query_as(
            "SELECT epoch,allocation_id,generation,retired_through,stopped FROM computer_connector_commands WHERE node_id=?")
            .bind(&b.node_id).fetch_optional(&self.pool).await.map_err(storage_error("read connector checkpoint"))?;
        let Some((epoch, allocation, generation, retired, stopped)) = row else {
            return Ok(CommandCheckpoint {
                generation: b.revision,
                ..Default::default()
            });
        };
        let same = allocation == b.allocation_id;
        Ok(CommandCheckpoint {
            epoch: epoch as u64,
            generation: if same { generation as u64 } else { b.revision },
            retired_through: retired as u64,
            stopped: stopped && same,
        })
    }

    pub(crate) async fn save_command(&self, node: &str, cmd: &ConnectorCommand) -> TalosResult<()> {
        let epoch = i64::try_from(cmd.command_epoch)
            .map_err(|_| TalosError::new(ErrorCode::Conflict, "Connector epoch exhausted."))?;
        let retired = if cmd.action == ConnectorCommandAction::Stop {
            cmd.binding_revision as i64
        } else {
            0
        };
        let saved=sqlx::query("INSERT INTO computer_connector_commands (node_id,epoch,allocation_id,generation,retired_through)
            SELECT node_id,?,?,?,? FROM computer_route_bindings WHERE node_id=? AND allocation_id=? AND revision=?
            AND (state <> 'retired' OR ? > 0)
            ON CONFLICT(node_id) DO UPDATE SET epoch=excluded.epoch,allocation_id=excluded.allocation_id,
            generation=excluded.generation,retired_through=MAX(retired_through,excluded.retired_through),
            stopped=CASE WHEN allocation_id=excluded.allocation_id THEN stopped ELSE 0 END
            WHERE epoch<excluded.epoch AND (? > 0 OR retired_through < ?)")
            .bind(epoch).bind(&cmd.allocation_id).bind(cmd.allocation_generation as i64).bind(retired)
            .bind(node).bind(&cmd.allocation_id).bind(cmd.binding_revision as i64).bind(retired)
            .bind(retired).bind(cmd.binding_revision as i64).execute(&self.pool).await.map_err(storage_error("persist connector command"))?;
        if saved.rows_affected() != 1 {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Connector command was superseded.",
            ));
        }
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

use super::DatabaseAgentNodeStore;
use crate::sqlite_helpers::{storage_error, with_write_tx};
use talos_error::{ErrorCode, TalosError, TalosResult};

impl DatabaseAgentNodeStore {
    /// Materialize an owner-authenticated deletion confirmed by the authoritative
    /// directory, even when optional account synchronization is disabled.
    pub async fn reconcile_deleted_registration(
        &self,
        node_id: &str,
        owner: &str,
    ) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            let changed = sqlx::query(&format!(
                "INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked)
                 VALUES(?,?,'','remote','disabled',0,0,1) ON CONFLICT(node_id) DO UPDATE SET {REVOCATION}
                 WHERE owner_user_id=excluded.owner_user_id AND mode='remote'"
            ))
            .bind(node_id)
            .bind(owner)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("retain authoritative Computer deletion"))?;
            if changed.rows_affected() != 1 {
                return Err(TalosError::authorization_denied());
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn read_deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>> {
        sqlx::query_scalar("SELECT owner_user_id FROM agent_nodes WHERE node_id = ? AND revoked<>0")
            .bind(node_id)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Computer deletion"))
    }
}

pub(crate) const REVOCATION: &str =
    "revoked=1,display_name='',status='disabled',created_at=0,updated_at=0,system_info=NULL";

pub(super) async fn delete_registration_in(
    tx: &mut sqlx::SqliteConnection,
    node_id: &str,
    owner: &str,
) -> TalosResult<()> {
    let affected = sqlx::query(&format!(
        "UPDATE agent_nodes SET {REVOCATION}
         WHERE node_id = ? AND owner_user_id = ? AND mode = 'remote' AND revoked=0",
    ))
    .bind(node_id)
    .bind(owner)
    .execute(&mut *tx)
    .await
    .map_err(storage_error("delete Computer registration"))?
    .rows_affected();
    if affected != 1 {
        return Err(TalosError::new(
            ErrorCode::ResourceNotFound,
            "Computer registration was not found.",
        ));
    }
    Ok(())
}

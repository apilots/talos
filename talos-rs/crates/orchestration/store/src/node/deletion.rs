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
            let existing: Option<String> = sqlx::query_scalar("SELECT owner_user_id FROM agent_nodes WHERE node_id = ? UNION ALL SELECT owner_user_id FROM computer_deletions WHERE node_id = ?")
                .bind(node_id).bind(node_id).fetch_optional(&mut **tx).await.map_err(storage_error("read deleted Computer owner"))?;
            if existing
                .as_deref()
                .is_some_and(|existing| existing != owner)
            {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "Computer belongs to another account.",
                ));
            }
            sqlx::query("INSERT INTO computer_deletions(node_id, owner_user_id, deleted_at) VALUES (?, ?, ?) ON CONFLICT(node_id) DO NOTHING")
                .bind(node_id).bind(owner).bind(chrono::Utc::now().timestamp()).execute(&mut **tx).await.map_err(storage_error("retain authoritative Computer deletion"))?;
            sqlx::query(
                "DELETE FROM agent_nodes WHERE node_id = ? AND owner_user_id = ? AND mode = 'remote'",
            )
            .bind(node_id)
            .bind(owner)
            .execute(&mut **tx)
            .await
            .map_err(storage_error("remove deleted Computer replica"))?;
            Ok(())
        })
        .await
    }

    pub(super) async fn read_deletion_owner(&self, node_id: &str) -> TalosResult<Option<String>> {
        sqlx::query_scalar("SELECT owner_user_id FROM computer_deletions WHERE node_id = ?")
            .bind(node_id)
            .fetch_optional(self.storage.pool())
            .await
            .map_err(storage_error("read Computer deletion"))
    }

    /// Retire the registration without removing Project, Session, attachment or disk data.
    pub(super) async fn delete_registration(
        &self,
        node_id: &str,
        owner: &str,
        expected_lease_token_hash: Option<[u8; 32]>,
        now_at: i64,
    ) -> TalosResult<()> {
        with_write_tx(&self.storage, async |tx| {
            super::managed_worker::ensure_node_has_no_active_turn(tx, node_id).await?;
            delete_registration_in(tx, node_id, owner, expected_lease_token_hash, now_at).await
        })
        .await
    }
}

pub(super) async fn delete_registration_in(
    tx: &mut sqlx::SqliteConnection,
    node_id: &str,
    owner: &str,
    expected_lease_token_hash: Option<[u8; 32]>,
    now_at: i64,
) -> TalosResult<()> {
    let affected = sqlx::query(
        "DELETE FROM agent_nodes WHERE node_id = ? AND owner_user_id = ? AND mode = 'remote' AND lease_token_hash IS ?",
    )
    .bind(node_id)
    .bind(owner)
    .bind(expected_lease_token_hash.as_ref().map(|hash| hash.as_slice()))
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
    sqlx::query(
        "INSERT INTO computer_deletions(node_id, owner_user_id, deleted_at) VALUES (?, ?, ?)",
    )
    .bind(node_id)
    .bind(owner)
    .bind(now_at)
    .execute(&mut *tx)
    .await
    .map_err(storage_error("record Computer deletion"))?;
    Ok(())
}

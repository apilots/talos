use talos_error::{ErrorCode, TalosError, TalosResult};

use crate::sqlite_helpers::storage_error;

pub(super) async fn delete_registration_in(
    tx: &mut sqlx::SqliteConnection,
    node_id: &str,
    owner: &str,
) -> TalosResult<()> {
    let affected = sqlx::query("DELETE FROM agent_nodes WHERE node_id = ? AND owner_user_id = ?")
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

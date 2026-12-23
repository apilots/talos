//! Stable management host identity for Relay and execution coordination.
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;

pub(crate) async fn open(storage: &dyn Storage) -> TalosResult<String> {
    let mut tx = storage.begin_transaction().await?;
    let generated = uuid::Uuid::new_v4();
    tx.execute(
        "INSERT OR IGNORE INTO management_host_identity(singleton, host_id) VALUES (1, ?)",
        &[&generated.to_string()],
    )
    .await?;
    let rows = tx
        .query(
            "SELECT host_id FROM management_host_identity WHERE singleton = 1",
            &[],
        )
        .await?;
    let identity = rows
        .first()
        .and_then(|row| row.get_string("host_id"))
        .filter(|identity| !identity.is_empty())
        .ok_or_else(|| TalosError::internal("Host identity is unavailable."))?;
    tx.commit().await?;
    Ok(identity)
}

#[cfg(test)]
#[path = "host_identity_tests.rs"]
mod tests;

use std::sync::Arc;

use talos_config::Config;
use talos_error::TalosResult;
use talos_storage::{create_storage, SqliteStorage, StorageConfig};
use talos_store::profile::{DatabaseProfileStore, ProfileStore};

/// Connect the SQLite storage used by startup upgrades and application stores.
pub(crate) async fn connect_application_storage(
    config: &Config,
) -> TalosResult<Arc<SqliteStorage>> {
    create_storage(&StorageConfig {
        database_type: config.storage.database_type,
        connection_string: config.storage.connection_string.clone(),
        max_connections: config.storage.max_connections,
    })
    .await
    .map(Arc::new)
}

/// Build database stores only after every startup upgrade has succeeded.
pub(crate) fn build_database_stores(
    storage: &Arc<SqliteStorage>,
) -> (Arc<SqliteStorage>, Arc<dyn ProfileStore>) {
    let profile_store: Arc<dyn ProfileStore> = Arc::new(DatabaseProfileStore::new(storage));
    (storage.clone(), profile_store)
}

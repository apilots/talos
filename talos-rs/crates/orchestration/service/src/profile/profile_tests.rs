use std::sync::Arc;

use chrono::{TimeZone, Utc};
use talos_store::profile::DatabaseProfileStore;
use talos_store::project::StorageProjectStore;
use talos_store::session::DatabaseSessionStore;

use super::ProfileService;
use crate::Actor;

#[tokio::test]
async fn profile_window_uses_the_configured_timezone() {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let profile_store = DatabaseProfileStore::new(&storage);
    let projects = Arc::new(StorageProjectStore::new(storage.clone()).await.unwrap());
    let sessions = Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap());
    for (owner, id) in [("user-1", "offline"), ("other", "private")] {
        sqlx::query("INSERT INTO sessions(session_key,agent_id,execution_node_id,workspace_id,user_id,source_type,source_provider,created_at,last_activity) VALUES(?,'agent','offline','ws',?,'http','http',1,1)").bind(id).bind(owner).execute(storage.pool()).await.unwrap();
        sqlx::query("INSERT INTO profile_message_usage VALUES(?,'turn',2)")
            .bind(id)
            .execute(storage.pool())
            .await
            .unwrap();
    }
    let service = ProfileService::new(
        sessions,
        projects,
        Arc::new(profile_store),
        "Asia/Shanghai".to_string(),
    );
    let now = Utc.with_ymd_and_hms(2026, 7, 15, 16, 30, 0).unwrap();

    let profile = service
        .read_profile_at(&Actor::regular("user-1"), now)
        .await
        .unwrap();

    assert_eq!(profile.as_of_date, "2026-07-16");
    assert_eq!((profile.session_count, profile.message_count), (1, 2));
    assert!(profile.daily_usage.is_empty());
}

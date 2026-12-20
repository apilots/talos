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
    let service = ProfileService::new(
        Arc::new(
            crate::test_support::session_service(
                Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap()),
                projects.clone(),
                Default::default(),
            )
            .await,
        ),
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
    assert!(profile.daily_usage.is_empty());
}

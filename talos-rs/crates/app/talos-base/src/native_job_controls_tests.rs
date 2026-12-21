use super::*;
use talos_error::ErrorCode;
use talos_store::automation::native_jobs::{NativeJobControlStore, SetNativeJobPaused};

#[tokio::test]
async fn native_job_pause_survives_repository_reopen_and_stays_instance_scoped() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("talos.yaml");
    std::fs::write(&config, "timezone: Asia/Shanghai\n").unwrap();
    let store = YamlNativeJobControlStore::new(config.clone());
    assert!(store.load_paused("instance-a").await.unwrap().is_empty());
    store
        .set_paused(SetNativeJobPaused {
            execution_instance_id: "instance-a",
            job_id: BuiltinJobId::ProfileUsageRetention,
            paused: true,
        })
        .await
        .unwrap();
    drop(store);
    let reopened = YamlNativeJobControlStore::new(config);
    assert_eq!(
        reopened.load_paused("instance-a").await.unwrap(),
        vec![BuiltinJobId::ProfileUsageRetention]
    );
    assert!(reopened.load_paused("instance-b").await.unwrap().is_empty());
    reopened
        .set_paused(SetNativeJobPaused {
            execution_instance_id: "instance-b",
            job_id: BuiltinJobId::DreamMemoryMaintenance,
            paused: true,
        })
        .await
        .unwrap();
    reopened
        .set_paused(SetNativeJobPaused {
            execution_instance_id: "instance-a",
            job_id: BuiltinJobId::ProfileUsageRetention,
            paused: false,
        })
        .await
        .unwrap();
    assert!(reopened.load_paused("instance-a").await.unwrap().is_empty());
    assert_eq!(
        reopened.load_paused("instance-b").await.unwrap(),
        vec![BuiltinJobId::DreamMemoryMaintenance]
    );
    assert!(reopened
        .load_paused(" ")
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

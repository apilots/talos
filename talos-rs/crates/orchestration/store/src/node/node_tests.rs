use talos_storage::SqliteStorage;
use talos_types::{NodeHealth, NodeMode, NodeStatus};

use super::*;

#[tokio::test]
async fn local_and_cached_remote_nodes_persist_and_delete_cleanly() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("agent-nodes.db");
    let database_path = database.to_str().unwrap();
    let storage = crate::sqlite_helpers::file_backed_sqlite(&database, 5).await;
    let nodes = SqliteNodeStore::new(&storage);

    let local = nodes.upsert_local(NodeStatus::Enabled, 10).await.unwrap();
    assert_eq!(local.node_id, talos_types::LOCAL_COMPUTER_ID);
    assert_eq!(local.mode(), NodeMode::Local);
    assert_eq!(local.status, NodeStatus::Enabled);

    let remote = talos_types::NodeInfo {
        node_id: "laptop-1".into(),
        owner_user_id: Some("user-1".into()),
        display_name: "Laptop".into(),
        mode: NodeMode::Remote,
        status: NodeStatus::Enabled,
        health: NodeHealth::Unknown,
        lease_expires_at: None,
        last_heartbeat_at: None,
        created_at: 10,
        updated_at: 10,
        available: false,
        credential_expires_at: None,
        system_info: Some(talos_types::NodeSystemInfo {
            os: talos_types::NodeOperatingSystem::MacOs,
            os_version: Some("macOS test".into()),
            architecture: "aarch64".into(),
            hostname: Some("test-laptop".into()),
            cpu_model: Some("Apple M2 Pro".into()),
            logical_cpu_count: 12,
            memory_bytes: 32 * 1024 * 1024 * 1024,
            board_model: None,
            network_interfaces: vec![],
            graphics: vec!["Apple M2 Pro".into()],
            runtime_version: "test".into(),
        }),
    };
    nodes.confirm_remote_computer(&remote).await.unwrap();
    drop(nodes);
    drop(storage);

    let reopened = SqliteStorage::new(database_path).await.unwrap();
    let nodes = SqliteNodeStore::new(&reopened);
    let saved = nodes.get("laptop-1").await.unwrap().unwrap();
    assert_eq!(saved.owner_user_id.as_deref(), Some("user-1"));
    assert_eq!(
        saved
            .system_info
            .as_ref()
            .and_then(|info| info.cpu_model.as_deref()),
        Some("Apple M2 Pro")
    );

    let renamed = nodes
        .rename(RenameNodeParams {
            node_id: "laptop-1".into(),
            display_name: "Renamed Laptop".into(),
            now_at: 20,
        })
        .await
        .unwrap();
    assert_eq!(renamed.display_name, "Renamed Laptop");

    let disabled = nodes
        .set_status(SetNodeStatusParams {
            node_id: "laptop-1".into(),
            status: NodeStatus::Disabled,
            now_at: 30,
        })
        .await
        .unwrap();
    assert_eq!(disabled.status, NodeStatus::Disabled);

    assert_eq!(
        nodes
            .list(ListNodesParams {
                exclude_node_id: None,
                scope: NodeListScope::Owner {
                    user_id: "user-2".into(),
                },
                query: None,
                cursor: None,
                limit: 50,
            })
            .await
            .unwrap()
            .data
            .len(),
        0
    );
    assert_eq!(
        nodes
            .list(ListNodesParams {
                exclude_node_id: None,
                scope: NodeListScope::All,
                query: None,
                cursor: None,
                limit: 50,
            })
            .await
            .unwrap()
            .data
            .len(),
        2
    );

    nodes.delete_owned("laptop-1", "user-1").await.unwrap();
    assert!(nodes.get("laptop-1").await.unwrap().is_none());
}

#[tokio::test]
async fn replace_remote_computers_prunes_stale_entries_for_owner() {
    let storage = crate::in_memory_storage().await.unwrap();
    let nodes = SqliteNodeStore::new(&storage);
    let mut computer = talos_types::NodeInfo {
        node_id: "cached".into(),
        owner_user_id: Some("owner".into()),
        display_name: "Laptop".into(),
        mode: NodeMode::Remote,
        status: NodeStatus::Enabled,
        health: NodeHealth::Unknown,
        lease_expires_at: None,
        last_heartbeat_at: None,
        created_at: 10,
        updated_at: 10,
        available: true,
        credential_expires_at: None,
        system_info: None,
    };
    nodes.confirm_remote_computer(&computer).await.unwrap();
    assert!(nodes.get("cached").await.unwrap().is_some());
    computer.owner_user_id = Some("other".into());
    assert!(nodes
        .replace_remote_computers("other", &[computer.clone()])
        .await
        .is_err());
    nodes.replace_remote_computers("owner", &[]).await.unwrap();
    assert!(nodes.get("cached").await.unwrap().is_none());
}

#[tokio::test]
async fn migration_rejects_legacy_worker_version_system_info_and_preserves_null_and_current_across_restart(
) {
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("node-snapshots.db");
    let storage = crate::sqlite_helpers::file_backed_sqlite(&db_path, 5).await;
    let nodes = SqliteNodeStore::new(&storage);

    let null_node = talos_types::NodeInfo {
        node_id: "cached-null".into(),
        owner_user_id: Some("user-1".into()),
        display_name: "Null Node".into(),
        mode: NodeMode::Remote,
        status: NodeStatus::Enabled,
        health: NodeHealth::Unknown,
        lease_expires_at: None,
        last_heartbeat_at: None,
        created_at: 10,
        updated_at: 10,
        available: true,
        credential_expires_at: None,
        system_info: None,
    };
    nodes.confirm_remote_computer(&null_node).await.unwrap();
    drop(nodes);
    drop(storage);

    let reopened = SqliteStorage::new(db_path.to_str().unwrap()).await.unwrap();
    crate::migration::run_embedded_migrations(reopened.pool())
        .await
        .unwrap();
    let nodes = SqliteNodeStore::new(&reopened);
    assert!(nodes
        .get("cached-null")
        .await
        .unwrap()
        .unwrap()
        .system_info
        .is_none());

    let legacy_json = serde_json::json!({
        "os": "linux",
        "osVersion": "24.04",
        "architecture": "x86_64",
        "hostname": "old-host",
        "cpuModel": null,
        "logicalCpuCount": 4,
        "memoryBytes": 1024,
        "boardModel": null,
        "networkInterfaces": [],
        "graphics": [],
        "workerVersion": "0.1.0"
    })
    .to_string();
    sqlx::query("UPDATE agent_nodes SET system_info = ? WHERE node_id = 'cached-null'")
        .bind(legacy_json)
        .execute(reopened.pool())
        .await
        .unwrap();
    let err = crate::migration::run_embedded_migrations(reopened.pool())
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::Conflict));
    assert!(err.to_api_error().message.contains("system_info"));
}

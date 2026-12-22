use agent_protocol::{NodeHealth, NodeMode, NodeStatus};
use talos_storage::SqliteStorage;

use super::*;

#[tokio::test]
async fn embedded_and_cached_remote_nodes_persist_and_enforce_revocation() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("agent-nodes.db");
    let database_path = database.to_str().unwrap();
    let storage = crate::sqlite_helpers::file_backed_sqlite(&database, 5).await;
    let nodes = DatabaseAgentNodeStore::new(&storage);

    let embedded = nodes
        .upsert_embedded(NodeStatus::Enabled, 10)
        .await
        .unwrap();
    assert_eq!(embedded.node_id, "embedded");
    assert_eq!(embedded.mode, NodeMode::Embedded);
    assert_eq!(embedded.status, NodeStatus::Enabled);

    let remote = talos_types::NodeInfo {
        node_id: "laptop-1".into(),
        owner_user_id: Some("user-1".into()),
        display_name: "Laptop".into(),
        mode: NodeMode::Remote,
        endpoint: None,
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
            worker_version: "test".into(),
        }),
    };
    nodes.confirm_remote_computer(&remote).await.unwrap();
    drop(nodes);
    drop(storage);

    let reopened = SqliteStorage::new(database_path).await.unwrap();
    let nodes = DatabaseAgentNodeStore::new(&reopened);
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
                    include_embedded: false,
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
                scope: NodeListScope::Owner {
                    user_id: "user-1".into(),
                    include_embedded: true,
                },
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
    assert_eq!(
        nodes.deletion_owner("laptop-1").await.unwrap().as_deref(),
        Some("user-1")
    );
    assert!(
        sqlx::query("DELETE FROM agent_nodes WHERE node_id = 'laptop-1'")
            .execute(reopened.pool())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn only_directory_refresh_can_supersede_legacy_sync_revocation() {
    let storage = crate::in_memory_storage().await.unwrap();
    sqlx::query("INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked) VALUES('cached','owner','','remote','disabled',0,0,2)")
        .execute(storage.pool())
        .await
        .unwrap();
    let nodes = DatabaseAgentNodeStore::new(&storage);
    let mut computer = talos_types::NodeInfo {
        node_id: "cached".into(),
        owner_user_id: Some("owner".into()),
        display_name: "Laptop".into(),
        mode: NodeMode::Remote,
        endpoint: None,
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
    assert!(nodes.get("cached").await.unwrap().is_none());
    computer.owner_user_id = Some("other".into());
    assert!(nodes
        .replace_remote_computers("other", &[computer.clone()])
        .await
        .is_err());
    computer.owner_user_id = Some("owner".into());
    nodes
        .replace_remote_computers("owner", &[computer.clone()])
        .await
        .unwrap();
    assert!(nodes.get("cached").await.unwrap().is_some());

    nodes
        .reconcile_deleted_registration("cached", "owner")
        .await
        .unwrap();
    nodes.confirm_remote_computer(&computer).await.unwrap();
    nodes
        .replace_remote_computers("owner", &[computer])
        .await
        .unwrap();
    assert!(nodes.get("cached").await.unwrap().is_none());
    assert!(nodes
        .reconcile_deleted_registration("cached", "other")
        .await
        .is_err());
    nodes
        .reconcile_deleted_registration("cached", "owner")
        .await
        .unwrap();
}

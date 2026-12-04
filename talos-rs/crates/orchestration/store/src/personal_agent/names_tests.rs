use super::*;
use crate::node::{AgentNodeStore, CreateNodeParams, DatabaseAgentNodeStore};
use agent_protocol::NodeMode;
use talos_storage::SqliteStorage;

fn ref_for(node_id: &str, agent_id: &str) -> AgentRef {
    AgentRef {
        node_id: node_id.into(),
        agent_id: agent_id.into(),
    }
}

async fn insert_node(storage: &SqliteStorage, node_id: &str) {
    DatabaseAgentNodeStore::new(storage)
        .create(CreateNodeParams {
            node_id: node_id.into(),
            owner_user_id: Some("owner".into()),
            display_name: "Worker".into(),
            mode: NodeMode::Remote,
            endpoint: None,
            credential_hash: Some([11; 32]),
            credential_expires_at: Some(300),
            now_at: 10,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn concurrent_names_are_unique_across_nodes_and_release_on_delete() {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    insert_node(&storage, "node-a").await;
    insert_node(&storage, "node-b").await;
    let store = StorageAgentMetadataStore::new(storage.clone());
    let first = ref_for("node-a", "agent-a");
    let second = ref_for("node-b", "agent-b");
    let (left, right) = tokio::join!(
        store.reserve_name(&first, "Reviewer"),
        store.reserve_name(&second, " reviewer "),
    );
    assert!(matches!(left, Ok((true, _))) ^ matches!(right, Ok((true, _))));
    let winner = if left.is_ok() { &first } else { &second };
    assert!(!store.reserve_name(winner, "REVIEWER").await.unwrap().0);
    store.release_all_names(winner).await.unwrap();
    let loser = if left.is_ok() { &second } else { &first };
    store.reserve_name(loser, "Reviewer").await.unwrap();
}

#[tokio::test]
async fn existing_offline_observation_blocks_global_management_name() {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    insert_node(&storage, "node-a").await;
    let store = StorageAgentMetadataStore::new(storage.clone());
    storage.execute("INSERT INTO agent_definition_observations(node_id,agent_id,name,enabled,provider_kind,definition_revision,system,retired,created_at,observed_at) VALUES('node-a','agent-a','Existing',1,'kernel',1,0,0,1,1)", &[]).await.unwrap();
    insert_node(&storage, "node-b").await;
    let result = store
        .reserve_name(&ref_for("node-b", "agent-b"), "existing")
        .await;
    assert!(result.unwrap_err().is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn successful_rename_releases_the_snapshot_name_after_refresh() {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    let store = StorageAgentMetadataStore::new(storage.clone());
    let original = ref_for("node-a", "agent-a");
    insert_node(&storage, "node-a").await;
    insert_node(&storage, "node-b").await;
    insert_node(&storage, "node-c").await;
    let before = agent_protocol::AgentDefinitionObservation {
        agent_id: original.agent_id.clone(),
        conversation_session_id: None,
        name: "Old name".into(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 1,
        system: false,
    };
    store.observe("node-a", &[before]).await.unwrap();
    let (newly_reserved, previous_name) = store.reserve_name(&original, "New name").await.unwrap();
    assert!(newly_reserved);
    assert_eq!(previous_name.as_deref(), Some("Old name"));
    let after = agent_protocol::AgentDefinitionObservation {
        agent_id: original.agent_id.clone(),
        conversation_session_id: None,
        name: "New name".into(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 2,
        system: false,
    };
    store.observe("node-a", &[after]).await.unwrap();
    store
        .release_name(&original, previous_name.as_deref().unwrap())
        .await
        .unwrap();
    store
        .reserve_name(&ref_for("node-b", "agent-b"), "Old name")
        .await
        .unwrap();
    assert!(store
        .reserve_name(&ref_for("node-c", "agent-c"), "New name")
        .await
        .is_err());
}

#[tokio::test]
async fn deleting_a_node_releases_its_names_and_orphan_observations_do_not_block() {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    insert_node(&storage, "node-a").await;
    insert_node(&storage, "node-b").await;
    storage.execute("INSERT INTO agent_definition_observations(node_id,agent_id,name,enabled,provider_kind,definition_revision,system,retired,created_at,observed_at) VALUES('deleted-node','orphan','Orphan name',1,'kernel',1,0,0,1,1)", &[]).await.unwrap();
    let store = StorageAgentMetadataStore::new(storage.clone());
    store
        .reserve_name(&ref_for("node-b", "agent-b"), "Orphan name")
        .await
        .unwrap();
    let deleted_node_agent = ref_for("node-a", "agent-a");
    store
        .reserve_name(&deleted_node_agent, "Released name")
        .await
        .unwrap();
    storage
        .execute("DELETE FROM agent_nodes WHERE node_id='node-a'", &[])
        .await
        .unwrap();
    store
        .reserve_name(&ref_for("node-b", "agent-c"), "Released name")
        .await
        .unwrap();
}

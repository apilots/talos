use super::*;
use crate::node::{AgentNodeStore, CreateNodeParams, DatabaseAgentNodeStore};
use agent_protocol::{AgentDefinitionObservation, NodeMode};
use talos_storage::SqliteStorage;

async fn setup() -> (
    Arc<SqliteStorage>,
    StorageAgentMetadataStore,
    AgentRef,
    AgentRef,
) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    for node_id in ["node-a", "node-b"] {
        DatabaseAgentNodeStore::new(storage.as_ref())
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
    let first = AgentRef {
        node_id: "node-a".into(),
        agent_id: "agent-a".into(),
    };
    let second = AgentRef {
        node_id: "node-b".into(),
        agent_id: "agent-b".into(),
    };
    (
        storage.clone(),
        StorageAgentMetadataStore::new(storage),
        first,
        second,
    )
}

#[tokio::test]
async fn concurrent_names_are_unique_across_computers() {
    let (_, store, first, second) = setup().await;
    let (left, right) = tokio::join!(
        store.reserve_name(&first, "Reviewer"),
        store.reserve_name(&second, " reviewer "),
    );
    let (winner, loser) = match (left.unwrap(), right.unwrap()) {
        (AgentNameReservation::Reserved, AgentNameReservation::Pending { node_id }) => {
            assert_eq!(node_id, first.node_id);
            (first, second)
        }
        (AgentNameReservation::Pending { node_id }, AgentNameReservation::Reserved) => {
            assert_eq!(node_id, second.node_id);
            (second, first)
        }
        other => panic!("expected one successful reservation, got {other:?}"),
    };
    store.observe(&winner.node_id, &[]).await.unwrap();
    assert_eq!(
        store.reserve_name(&loser, "Reviewer").await.unwrap(),
        AgentNameReservation::Reserved
    );
}

#[tokio::test]
async fn observation_keeps_committed_names_occupied_until_rename_or_computer_removal() {
    let (storage, store, original, other) = setup().await;
    let mut definition = AgentDefinitionObservation {
        agent_id: original.agent_id.clone(),
        conversation_session_id: None,
        name: "Old name".into(),
        enabled: true,
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 1,
        system: false,
    };
    store
        .observe(&original.node_id, &[definition.clone()])
        .await
        .unwrap();
    assert_eq!(
        store.reserve_name(&original, "New name").await.unwrap(),
        AgentNameReservation::Reserved
    );
    assert_eq!(
        store.reserve_name(&other, "Old name").await.unwrap(),
        AgentNameReservation::Occupied
    );
    definition.name = "New name".into();
    definition.definition_revision = 2;
    store
        .observe(&original.node_id, &[definition])
        .await
        .unwrap();
    assert_eq!(
        store.reserve_name(&other, "Old name").await.unwrap(),
        AgentNameReservation::Reserved
    );
    assert_eq!(
        store.reserve_name(&other, "New name").await.unwrap(),
        AgentNameReservation::Occupied
    );
    storage
        .execute(
            "DELETE FROM agent_nodes WHERE node_id=?",
            &[&original.node_id],
        )
        .await
        .unwrap();
    assert_eq!(
        store.reserve_name(&other, "New name").await.unwrap(),
        AgentNameReservation::Reserved
    );
}

use super::*;
use crate::node::{AgentNodeStore, CreateNodeParams, DatabaseAgentNodeStore};
use agent_protocol::{AgentDefinitionObservation, NodeMode};
use talos_storage::SqliteStorage;

async fn setup() -> (Arc<SqliteStorage>, StorageAgentMetadataStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    let nodes = DatabaseAgentNodeStore::new(storage.as_ref());
    for (node_id, owner_id) in [
        ("node-a", "owner"),
        ("node-b", "owner"),
        ("node-c", "other-owner"),
    ] {
        nodes
            .create(CreateNodeParams {
                node_id: node_id.into(),
                owner_user_id: Some(owner_id.into()),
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
    nodes
        .upsert_embedded(talos_types::NodeStatus::Enabled, 10)
        .await
        .unwrap();
    let store = StorageAgentMetadataStore::new(storage.clone());
    (storage, store)
}

fn agent(node_id: &str, agent_id: &str) -> AgentRef {
    AgentRef {
        node_id: node_id.into(),
        agent_id: agent_id.into(),
    }
}

#[tokio::test]
async fn concurrent_names_are_unique_across_computers_of_the_same_owner() {
    let (storage, store) = setup().await;
    let first = agent("node-a", "agent-a");
    let second = agent("node-b", "agent-b");
    let (left, right) = tokio::join!(
        store.reserve_name(&first, "Reviewer"),
        store.reserve_name(&second, " reviewer "),
    );
    let (winner, loser, error) = match (left, right) {
        (Ok(AgentNameClaim::New), Err(error)) => (first, second, error),
        (Err(error), Ok(AgentNameClaim::New)) => (second, first, error),
        other => panic!("expected one successful reservation, got {other:?}"),
    };
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    store.observe(&winner.node_id, &[]).await.unwrap();
    let error = store.reserve_name(&loser, "Reviewer").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    storage
        .execute(
            "UPDATE agent_nodes SET lease_token_hash=zeroblob(32), lease_expires_at=20 WHERE node_id=?",
            &[&winner.node_id],
        )
        .await
        .unwrap();
    store.observe(&winner.node_id, &[]).await.unwrap();
    assert_eq!(
        store.reserve_name(&loser, "Reviewer").await.unwrap(),
        AgentNameClaim::New
    );
}

#[tokio::test]
async fn confirmed_deletion_releases_only_the_deleted_agents_pending_names() {
    let (_, store) = setup().await;
    let deleted = agent("node-a", "agent-a");
    let sibling = agent("node-a", "agent-b");
    let remote = agent("node-b", "agent-a");
    store.reserve_name(&deleted, "Reviewer").await.unwrap();
    store.reserve_name(&sibling, "Planner").await.unwrap();
    store.reserve_name(&remote, "Writer").await.unwrap();

    store.retire_definition(&deleted).await.unwrap();

    store.reserve_name(&sibling, "Reviewer").await.unwrap();
    for occupied in ["Planner", "Writer"] {
        let error = store.reserve_name(&deleted, occupied).await.unwrap_err();
        assert_eq!(error.error_code(), ErrorCode::Conflict);
    }
}

#[tokio::test]
async fn pending_and_committed_names_are_isolated_by_computer_owner() {
    let (_, store) = setup().await;
    let original = agent("node-a", "agent-a");
    let other_owner = agent("node-c", "agent-b");
    let embedded = agent("embedded", "agent-c");
    store.reserve_name(&original, "Reviewer").await.unwrap();
    store.reserve_name(&other_owner, "Reviewer").await.unwrap();
    store.reserve_name(&embedded, "Reviewer").await.unwrap();

    let same_embedded = agent("embedded", "agent-d");
    let error = store
        .reserve_name(&same_embedded, "Reviewer")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    store
        .observe(&original.node_id, &[definition(&original, "Planner", 1)])
        .await
        .unwrap();
    store.reserve_name(&other_owner, "Planner").await.unwrap();
    store.reserve_name(&embedded, "Planner").await.unwrap();
    let same_owner = agent("node-b", "agent-e");
    let error = store
        .reserve_name(&same_owner, "Planner")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn observation_keeps_committed_names_occupied_until_rename_or_computer_removal() {
    let (storage, store) = setup().await;
    let original = agent("node-a", "agent-a");
    let other = agent("node-b", "agent-b");
    store
        .observe(&original.node_id, &[definition(&original, "Old name", 1)])
        .await
        .unwrap();
    store.reserve_name(&original, "New name").await.unwrap();
    let error = store.reserve_name(&other, "Old name").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store
        .observe(&original.node_id, &[definition(&original, "New name", 2)])
        .await
        .unwrap();
    store.reserve_name(&other, "Old name").await.unwrap();
    let error = store.reserve_name(&other, "New name").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    storage
        .execute(
            "DELETE FROM agent_nodes WHERE node_id=?",
            &[&original.node_id],
        )
        .await
        .unwrap();
    store.reserve_name(&other, "New name").await.unwrap();
}

fn definition(agent: &AgentRef, name: &str, revision: u64) -> AgentDefinitionObservation {
    AgentDefinitionObservation {
        agent_id: agent.agent_id.clone(),
        conversation_session_id: None,
        name: name.into(),
        enabled: true,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: revision,
        system: false,
    }
}

#[tokio::test]
async fn inventory_cannot_take_another_computers_committed_or_pending_name() {
    let (_, store) = setup().await;
    let owner = agent("node-a", "owner");
    let sibling = agent("node-b", "other");
    store
        .observe("node-a", &[definition(&owner, "Reviewer", 1)])
        .await
        .unwrap();
    store.reserve_name(&owner, "Planner").await.unwrap();
    for name in [" reviewer ", "PLANNER"] {
        let error = store
            .observe("node-b", &[definition(&sibling, name, 2)])
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::Conflict));
    }
}

#[tokio::test]
async fn multiple_pending_names_preserve_the_observed_binding_and_recover_independently() {
    let (_, store) = setup().await;
    let original = agent("node-a", "agent-a");
    let other = agent("node-b", "agent-b");
    store
        .save_binding(&original, &definition(&original, "Old", 1))
        .await
        .unwrap();
    for name in ["First", "Second"] {
        store.reserve_name(&original, name).await.unwrap();
    }
    for name in ["Old", "First", "Second"] {
        assert!(store
            .reserve_name(&other, name)
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }
    let catalog = store
        .query_catalog(AgentCatalogParams {
            agent_id: None,
            scope: crate::node::NodeListScope::All,
            node_id: None,
            local_alias: None,
        })
        .await
        .unwrap();
    assert_eq!(catalog.len(), 1);
    store.release_name(&original, "First").await.unwrap();
    store.reserve_name(&other, "First").await.unwrap();
    store
        .save_binding(&original, &definition(&original, "Second", 2))
        .await
        .unwrap();
    store.reserve_name(&other, "Old").await.unwrap();
    assert!(store
        .reserve_name(&other, "Second")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

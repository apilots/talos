use super::*;
use crate::node::{AgentNodeStore, DatabaseAgentNodeStore};
use agent_protocol::{AgentDefinitionObservation, NodeHealth, NodeMode, NodeStatus};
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
            .confirm_remote_computer(&talos_types::NodeInfo {
                node_id: node_id.into(),
                owner_user_id: Some(owner_id.into()),
                display_name: "Worker".into(),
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
                system_info: None,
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
async fn concurrent_names_are_unique_within_the_same_computer() {
    let (_storage, store) = setup().await;
    let first = agent("node-a", "agent-a");
    let second = agent("node-a", "agent-b");
    let remote = agent("node-b", "agent-a");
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
    assert_eq!(
        store.reserve_name(&remote, "Reviewer").await.unwrap(),
        AgentNameClaim::New
    );

    store.observe(&winner.node_id, &[]).await.unwrap();
    let error = store.reserve_name(&loser, "Reviewer").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    store.release_name(&winner, "Reviewer").await.unwrap();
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
    let error = store.reserve_name(&deleted, "Planner").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store.reserve_name(&deleted, "Writer").await.unwrap();
}

#[tokio::test]
async fn pending_and_committed_names_are_scoped_per_computer() {
    let (_, store) = setup().await;
    let computer_a = agent("node-a", "agent-a");
    let computer_b_same_owner = agent("node-b", "agent-b");
    let other_owner = agent("node-c", "agent-c");
    let embedded = agent("embedded", "agent-d");
    store.reserve_name(&computer_a, "Coder").await.unwrap();
    store
        .reserve_name(&computer_b_same_owner, "Coder")
        .await
        .unwrap();
    store.reserve_name(&other_owner, "Coder").await.unwrap();
    store.reserve_name(&embedded, "Coder").await.unwrap();

    let same_computer_a = agent("node-a", "agent-e");
    let error = store
        .reserve_name(&same_computer_a, " coder ")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    let same_embedded = agent("embedded", "agent-f");
    let error = store
        .reserve_name(&same_embedded, "Coder")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    store
        .observe(
            &computer_a.node_id,
            &[definition(&computer_a, "Planner", 1)],
        )
        .await
        .unwrap();
    store
        .observe(
            &computer_b_same_owner.node_id,
            &[definition(&computer_b_same_owner, "Planner", 1)],
        )
        .await
        .unwrap();
    store.reserve_name(&other_owner, "Planner").await.unwrap();
    store.reserve_name(&embedded, "Planner").await.unwrap();
    let error = store
        .reserve_name(&same_computer_a, "Planner")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn observation_keeps_committed_names_occupied_until_rename_or_computer_removal() {
    let (storage, store) = setup().await;
    let original = agent("node-a", "agent-a");
    let same_computer = agent("node-a", "agent-b");
    let other_computer = agent("node-b", "agent-c");
    store
        .observe(&original.node_id, &[definition(&original, "Old name", 1)])
        .await
        .unwrap();
    store.reserve_name(&original, "New name").await.unwrap();
    store
        .reserve_name(&other_computer, "Old name")
        .await
        .unwrap();
    let error = store
        .reserve_name(&same_computer, "Old name")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store
        .observe(&original.node_id, &[definition(&original, "New name", 2)])
        .await
        .unwrap();
    store
        .reserve_name(&same_computer, "Old name")
        .await
        .unwrap();
    let error = store
        .reserve_name(&same_computer, "New name")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store.retire_definition(&original).await.unwrap();
    store
        .reserve_name(&same_computer, "New name")
        .await
        .unwrap();
    storage
        .execute(
            "DELETE FROM agent_nodes WHERE node_id=?",
            &[&original.node_id],
        )
        .await
        .unwrap();
    let error = store
        .reserve_name(&same_computer, "Another")
        .await
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::PermissionDenied);
    store
        .reserve_name(&other_computer, "New name")
        .await
        .unwrap();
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
async fn inventory_rejects_duplicate_names_on_the_same_computer_but_allows_across_computers() {
    let (_, store) = setup().await;
    let owner = agent("node-a", "owner");
    let same_computer = agent("node-a", "other");
    let other_computer = agent("node-b", "other");
    store
        .observe("node-a", &[definition(&owner, "Reviewer", 1)])
        .await
        .unwrap();
    store.reserve_name(&owner, "Planner").await.unwrap();
    store
        .observe("node-b", &[definition(&other_computer, "Reviewer", 1)])
        .await
        .unwrap();
    for name in [" reviewer ", "PLANNER"] {
        let error = store
            .observe(
                "node-a",
                &[
                    definition(&owner, "Reviewer", 1),
                    definition(&same_computer, name, 2),
                ],
            )
            .await
            .unwrap_err();
        assert!(error.is_code(ErrorCode::Conflict));
    }
}

#[tokio::test]
async fn multiple_pending_names_preserve_the_observed_binding_and_recover_independently() {
    let (_, store) = setup().await;
    let original = agent("node-a", "agent-a");
    let same_computer = agent("node-a", "agent-b");
    store
        .save_binding(&original, &definition(&original, "Old", 1))
        .await
        .unwrap();
    for name in ["First", "Second"] {
        store.reserve_name(&original, name).await.unwrap();
    }
    for name in ["Old", "First", "Second"] {
        assert!(store
            .reserve_name(&same_computer, name)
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
    store.reserve_name(&same_computer, "First").await.unwrap();
    store
        .save_binding(&original, &definition(&original, "Second", 2))
        .await
        .unwrap();
    store.reserve_name(&same_computer, "Old").await.unwrap();
    assert!(store
        .reserve_name(&same_computer, "Second")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn unified_row_with_user_presentation_enforces_and_releases_unique_name() {
    let (_, store) = setup().await;
    let owner = agent("node-a", "agent-a");
    let sibling = agent("node-a", "agent-b");
    let presentation = agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: None,
        revision: 0,
        created_at: 0,
        updated_at: 0,
    };
    store
        .save_agent(
            &owner,
            "owner",
            &definition(&owner, "Reviewer", 1),
            &presentation,
        )
        .await
        .unwrap();
    assert!(store
        .reserve_name(&sibling, " reviewer ")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    store.retire_definition(&owner).await.unwrap();
    store.reserve_name(&sibling, "Reviewer").await.unwrap();
}

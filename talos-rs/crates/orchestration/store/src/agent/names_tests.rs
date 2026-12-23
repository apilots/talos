use super::*;
use crate::node::{NodeStore, SqliteNodeStore};
use agent_protocol::AgentDefinitionObservation;
use talos_storage::SqliteStorage;
use talos_types::LOCAL_COMPUTER_ID;

async fn setup() -> (Arc<SqliteStorage>, SqliteAgentStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    let nodes = SqliteNodeStore::new(storage.as_ref());
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 10)
        .await
        .unwrap();
    let store = SqliteAgentStore::new(storage.clone());
    (storage, store)
}

fn agent(agent_id: &str) -> AgentRef {
    AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: agent_id.into(),
    }
}

#[tokio::test]
async fn concurrent_names_are_unique_on_local_computer() {
    let (_storage, store) = setup().await;
    let first = agent("agent-a");
    let second = agent("agent-b");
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

    store.reserve_name(&winner, "Another").await.unwrap();
    store.release_name(&winner, "Reviewer").await.unwrap();
    assert_eq!(
        store.reserve_name(&loser, "Reviewer").await.unwrap(),
        AgentNameClaim::New
    );
}

#[tokio::test]
async fn confirmed_deletion_releases_only_the_deleted_agents_pending_names() {
    let (_, store) = setup().await;
    let deleted = agent("agent-a");
    let sibling = agent("agent-b");
    store.reserve_name(&deleted, "Reviewer").await.unwrap();
    store.reserve_name(&sibling, "Planner").await.unwrap();

    store.retire_definition(&deleted).await.unwrap();

    store.reserve_name(&sibling, "Reviewer").await.unwrap();
    let error = store.reserve_name(&deleted, "Planner").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn pending_and_committed_names_are_unique_case_insensitively() {
    let (_, store) = setup().await;
    let first = agent("agent-a");
    let second = agent("agent-b");
    store.reserve_name(&first, "Coder").await.unwrap();

    let error = store.reserve_name(&second, " coder ").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);

    store
        .observe(LOCAL_COMPUTER_ID, &[definition(&first, "Planner", 1)])
        .await
        .unwrap();
    let error = store.reserve_name(&second, "Planner").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn observation_keeps_committed_names_occupied_until_rename_or_retirement() {
    let (_, store) = setup().await;
    let original = agent("agent-a");
    let sibling = agent("agent-b");
    store
        .observe(LOCAL_COMPUTER_ID, &[definition(&original, "Old name", 1)])
        .await
        .unwrap();
    store.reserve_name(&original, "New name").await.unwrap();
    let error = store.reserve_name(&sibling, "Old name").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store
        .observe(LOCAL_COMPUTER_ID, &[definition(&original, "New name", 2)])
        .await
        .unwrap();
    store.reserve_name(&sibling, "Old name").await.unwrap();
    let error = store.reserve_name(&sibling, "New name").await.unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::Conflict);
    store.retire_definition(&original).await.unwrap();
    store.reserve_name(&sibling, "New name").await.unwrap();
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
async fn inventory_rejects_duplicate_names_on_local_computer() {
    let (_, store) = setup().await;
    let owner = agent("owner");
    let other = agent("other");
    store
        .observe(LOCAL_COMPUTER_ID, &[definition(&owner, "Reviewer", 1)])
        .await
        .unwrap();
    store.reserve_name(&owner, "Planner").await.unwrap();
    for name in [" reviewer ", "PLANNER"] {
        let error = store
            .observe(
                LOCAL_COMPUTER_ID,
                &[
                    definition(&owner, "Reviewer", 1),
                    definition(&other, name, 2),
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
    let original = agent("agent-a");
    let sibling = agent("agent-b");
    store
        .save_binding(&original, &definition(&original, "Old", 1))
        .await
        .unwrap();
    for name in ["First", "Second"] {
        store.reserve_name(&original, name).await.unwrap();
    }
    for name in ["Old", "First", "Second"] {
        assert!(store
            .reserve_name(&sibling, name)
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
    }
    let catalog = store
        .query_catalog(AgentCatalogParams { agent_id: None })
        .await
        .unwrap();
    assert_eq!(catalog.len(), 1);
    store.release_name(&original, "First").await.unwrap();
    store.reserve_name(&sibling, "First").await.unwrap();
    store
        .save_binding(&original, &definition(&original, "Second", 2))
        .await
        .unwrap();
    store.reserve_name(&sibling, "Old").await.unwrap();
    assert!(store
        .reserve_name(&sibling, "Second")
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn unified_row_with_user_presentation_enforces_and_releases_unique_name() {
    let (_, store) = setup().await;
    let owner = agent("agent-a");
    let sibling = agent("agent-b");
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

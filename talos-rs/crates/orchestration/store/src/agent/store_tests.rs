use super::*;
use talos_storage::SqliteStorage;
use talos_types::{AgentDefinitionInfo, AgentProviderKind, LOCAL_COMPUTER_ID};

async fn store() -> (Arc<SqliteStorage>, SqliteAgentStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    (storage.clone(), SqliteAgentStore::new(storage))
}
fn definition() -> AgentDefinitionInfo {
    AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Reviewer".into(),
        enabled: true,
        description: "Review code".into(),
        provider_kind: AgentProviderKind::Kernel,
        provider_available: true,
        definition_revision: 1,
        system: false,
    }
}
fn observation(value: &AgentDefinitionInfo) -> agent_protocol::AgentDefinitionObservation {
    agent_protocol::AgentDefinitionObservation::from(value)
}

#[tokio::test]
async fn confirmed_removal_retires_inventory_and_preserves_binding() {
    let (storage, store) = store().await;
    store
        .observe(LOCAL_COMPUTER_ID, &[observation(&definition())])
        .await
        .unwrap();
    store.observe(LOCAL_COMPUTER_ID, &[]).await.unwrap();
    let page = store
        .query_catalog(AgentCatalogParams { agent_id: None })
        .await
        .unwrap();
    assert!(page.is_empty());
    let retired: i64 =
        sqlx::query_scalar("SELECT retired FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(retired, 1);
}

#[tokio::test]
async fn catalog_filters_by_agent_id() {
    let (_storage, store) = store().await;
    let mut first = definition();
    first.agent_id = "alpha".into();
    let mut second = definition();
    second.agent_id = "beta".into();
    second.name = "Beta".into();
    store
        .observe(
            LOCAL_COMPUTER_ID,
            &[observation(&first), observation(&second)],
        )
        .await
        .unwrap();
    let page = store
        .query_catalog(AgentCatalogParams { agent_id: None })
        .await
        .unwrap();
    assert_eq!(page.len(), 2);
    assert!(page.iter().all(|(node, _)| node == LOCAL_COMPUTER_ID));
    assert_eq!(page[0].1.agent_id, "alpha");
    assert_eq!(page[1].1.agent_id, "beta");

    let single = store
        .query_catalog(AgentCatalogParams {
            agent_id: Some("beta".into()),
        })
        .await
        .unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].1.agent_id, "beta");
}

#[tokio::test]
async fn unified_single_row_preserves_presentation_across_observations_and_computes_activity() {
    let (storage, store) = store().await;
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let mut def = definition();
    def.conversation_session_id = Some("conv-1".into());
    let obs = observation(&def);
    let initial = agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: None,
        revision: 0,
        created_at: 0,
        updated_at: 0,
    };
    let created = store
        .save_agent(&target, "alice", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(created.revision, 1);

    let updated_presentation = agent_protocol::AgentPresentation {
        shape: "hex".into(),
        color: "mint".into(),
        file_id: String::new(),
        model_selection: None,
        revision: created.revision,
        created_at: created.created_at,
        updated_at: created.updated_at,
    };
    let saved = store
        .save_agent_presentation("reviewer", "alice", &updated_presentation)
        .await
        .unwrap();
    assert_eq!(saved.revision, 2);

    // Re-observing the definition must preserve presentation and keep strictly 1 row.
    store
        .observe(LOCAL_COMPUTER_ID, std::slice::from_ref(&obs))
        .await
        .unwrap();
    let row_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(row_count, 1);

    let alice_read = store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice_read.revision, 2);
    assert_eq!(alice_read.shape, "hex");
    assert!(store
        .read_agent_presentation("reviewer", "bob")
        .await
        .unwrap()
        .is_none());

    // Conflict when bob or stale revision tries to update.
    assert!(store
        .save_agent_presentation("reviewer", "bob", &updated_presentation)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    // Seed session activity for alice and verify single-query catalog join.
    storage
        .execute(
            "INSERT INTO sessions(session_key,user_id,agent_id,initial_statistics)
             VALUES('conv-1','alice','reviewer','{\"last_activity\":45000}')",
            &[],
        )
        .await
        .unwrap();
    let catalog = store
        .list_agent_catalog_with_activity(AgentCatalogParams { agent_id: None }, "alice")
        .await
        .unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].activity, Some(45000));
    assert_eq!(catalog[0].presentation.as_ref().unwrap().revision, 2);

    let bob_catalog = store
        .list_agent_catalog_with_activity(AgentCatalogParams { agent_id: None }, "bob")
        .await
        .unwrap();
    assert_eq!(bob_catalog.len(), 1);
    assert_eq!(bob_catalog[0].activity, None);
    assert!(bob_catalog[0].presentation.is_none());

    // Retire and recreate with the same agent_id on the single row.
    store.retire_definition(&target).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());
    let recreated = store
        .save_agent(&target, "bob", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(recreated.revision, 1);
    let row_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agents WHERE agent_id='reviewer' AND pending=0")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    assert_eq!(row_count_after, 1);
}

#[tokio::test]
async fn reobserving_retired_agent_preserves_presentation_while_explicit_delete_clears_it() {
    let (_storage, store) = store().await;
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let obs = observation(&definition());
    let model_selection = talos_types::ModelSelection {
        model_ref: talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet".into(),
        },
        reasoning_effort: None,
        agent_options: None,
    };
    let initial = agent_protocol::AgentPresentation {
        shape: "orbit".into(),
        color: "blue".into(),
        file_id: String::new(),
        model_selection: Some(model_selection.clone()),
        revision: 0,
        created_at: 0,
        updated_at: 0,
    };
    let created = store
        .save_agent(&target, "alice", &obs, &initial)
        .await
        .unwrap();
    assert_eq!(created.revision, 1);

    // An older snapshot omitting the agent retires it without deleting presentation.
    store.observe(LOCAL_COMPUTER_ID, &[]).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());

    // A fresh snapshot restores owner, avatar, model selection, and revision.
    store
        .observe(LOCAL_COMPUTER_ID, std::slice::from_ref(&obs))
        .await
        .unwrap();
    let restored = store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.shape, "orbit");
    assert_eq!(restored.color, "blue");
    assert_eq!(restored.model_selection, Some(model_selection));
    assert_eq!(restored.revision, 1);

    // Explicit deletion clears presentation so re-observing does not resurrect it.
    store.retire_definition(&target).await.unwrap();
    store.observe(LOCAL_COMPUTER_ID, &[obs]).await.unwrap();
    assert!(store
        .read_agent_presentation("reviewer", "alice")
        .await
        .unwrap()
        .is_none());
}

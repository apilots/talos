use super::*;
use talos_storage::SqliteStorage;
use talos_types::{AgentAvatarColor, AgentAvatarShape};

async fn store() -> (Arc<SqliteStorage>, StorageAgentMetadataStore) {
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    crate::migration::run_migrations(storage.pool(), &crate::migration::test_migrations_dir())
        .await
        .unwrap();
    (storage.clone(), StorageAgentMetadataStore::new(storage))
}
fn target() -> AgentRef {
    AgentRef {
        node_id: "node-a".into(),
        agent_id: "reviewer".into(),
    }
}
fn avatar(color: AgentAvatarColor) -> AgentAvatar {
    AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color,
    }
}
fn definition() -> AgentDefinitionInfo {
    AgentDefinitionInfo {
        conversation_session_id: None,
        agent_id: "reviewer".into(),
        name: "Reviewer".into(),
        enabled: true,
        description: "Review code".into(),
        instructions: "Private trusted instructions".into(),
        provider_kind: AgentProviderKind::Kernel,
        definition_revision: 1,
        system: false,
    }
}

#[tokio::test]
async fn metadata_survives_reconstruction_and_equal_attach_retry() {
    let (storage, store) = store().await;
    let first = store
        .update(
            "user-a",
            &target(),
            None,
            avatar(AgentAvatarColor::Ink),
            None,
        )
        .await
        .unwrap();
    let reloaded = StorageAgentMetadataStore::new(storage);
    assert_eq!(
        first,
        reloaded
            .update(
                "user-a",
                &target(),
                None,
                avatar(AgentAvatarColor::Ink),
                None
            )
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn concurrent_metadata_edits_commit_only_one_expected_revision() {
    let (_, store) = store().await;
    let target = target();
    store
        .update("user-a", &target, None, avatar(AgentAvatarColor::Ink), None)
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        store.update(
            "user-a",
            &target,
            Some(1),
            avatar(AgentAvatarColor::Blue),
            None
        ),
        store.update(
            "user-a",
            &target,
            Some(1),
            avatar(AgentAvatarColor::Coral),
            None
        )
    );
    assert!(
        matches!((left,right),(Ok(_),Err(error)) | (Err(error),Ok(_)) if error.is_code(ErrorCode::Conflict))
    );
}

#[tokio::test]
async fn metadata_does_not_cross_accounts() {
    let (_, store) = store().await;
    store
        .update(
            "user-a",
            &target(),
            None,
            avatar(AgentAvatarColor::Ink),
            None,
        )
        .await
        .unwrap();
    assert_eq!(store.read("user-b", &target()).await.unwrap(), None);
}

#[tokio::test]
async fn confirmed_removal_retires_inventory_and_retains_historical_metadata() {
    let (storage, store) = store().await;
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)",&[]).await.unwrap();
    let metadata = store
        .update(
            "user-a",
            &target(),
            None,
            avatar(AgentAvatarColor::Ink),
            None,
        )
        .await
        .unwrap();
    store.observe("node-a", &[definition()]).await.unwrap();
    store.observe("node-a", &[]).await.unwrap();
    let page = store
        .query_catalog(AgentCatalogParams {
            agent_id: None,
            user_id: "user-a".into(),
            scope: crate::node::NodeListScope::Embedded,
            excluded_node: None,
            node_id: None,
            query: None,
            after: None,
            limit: 20,
        })
        .await
        .unwrap();
    assert_eq!(
        (page.data, store.read("user-a", &target()).await.unwrap()),
        (vec![], Some(metadata))
    );
}

#[tokio::test]
async fn catalog_reads_join_metadata_and_page_without_crossing_owner_scope() {
    let (storage, store) = store().await;
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)", &[]).await.unwrap();
    let mut first = definition();
    first.agent_id = "alpha".into();
    let mut second = definition();
    second.agent_id = "beta".into();
    store.observe("node-a", &[first, second]).await.unwrap();
    store
        .update(
            "user-a",
            &AgentRef {
                node_id: "node-a".into(),
                agent_id: "alpha".into(),
            },
            None,
            avatar(AgentAvatarColor::Blue),
            None,
        )
        .await
        .unwrap();
    let params = |after| AgentCatalogParams {
        agent_id: None,
        user_id: "user-a".into(),
        scope: crate::node::NodeListScope::Embedded,
        excluded_node: None,
        node_id: None,
        query: None,
        after,
        limit: 1,
    };
    let first = store.query_catalog(params(None)).await.unwrap();
    assert_eq!(
        first.data[0].metadata.as_ref().unwrap().avatar,
        avatar(AgentAvatarColor::Blue)
    );
    let second = store
        .query_catalog(params(first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.data[0].agent_ref.agent_id, "beta");
    let mut other_user = params(None);
    other_user.user_id = "user-b".into();
    let other = store.query_catalog(other_user).await.unwrap();
    assert!(other.data.iter().all(|agent| agent.metadata.is_none()));
    let mut unowned = params(None);
    unowned.user_id = "user-b".into();
    unowned.scope = crate::node::NodeListScope::Owner {
        user_id: "user-b".into(),
        include_embedded: false,
    };
    assert!(store.query_catalog(unowned).await.unwrap().data.is_empty());
}

#[tokio::test]
async fn model_preference_survives_reload_and_catalog() {
    let (storage, store) = store().await;
    let selection: talos_types::ModelSelection = serde_json::from_value(serde_json::json!({
        "modelRef": { "provider": "controlled", "id": "alternate" },
        "reasoningEffort": null
    }))
    .unwrap();
    store
        .update(
            "user-a",
            &target(),
            None,
            avatar(AgentAvatarColor::Ink),
            Some(selection.clone()),
        )
        .await
        .unwrap();
    let reloaded = StorageAgentMetadataStore::new(storage);
    assert_eq!(
        reloaded
            .read("user-a", &target())
            .await
            .unwrap()
            .unwrap()
            .metadata
            .model_selection,
        Some(selection)
    );
}

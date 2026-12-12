use super::*;
use talos_storage::SqliteStorage;
use talos_types::{AgentAvatarColor, AgentAvatarShape, AgentDefinitionInfo};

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
async fn metadata_survives_reconstruction_and_equal_attach_retry() {
    let (storage, store) = store().await;
    let first = store
        .save_definition(
            "user-a",
            &target(),
            &observation(&definition()),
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
            .save_definition(
                "user-a",
                &target(),
                &observation(&definition()),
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
    let observed = observation(&definition());
    store
        .save_definition(
            "user-a",
            &target,
            &observed,
            None,
            avatar(AgentAvatarColor::Ink),
            None,
        )
        .await
        .unwrap();
    let (left, right) = tokio::join!(
        store.save_definition(
            "user-a",
            &target,
            &observed,
            Some(1),
            avatar(AgentAvatarColor::Blue),
            None
        ),
        store.save_definition(
            "user-a",
            &target,
            &observed,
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
        .save_definition(
            "user-a",
            &target(),
            &observation(&definition()),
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
        .save_definition(
            "user-a",
            &target(),
            &observation(&definition()),
            None,
            avatar(AgentAvatarColor::Ink),
            None,
        )
        .await
        .unwrap();
    store
        .observe("node-a", &[observation(&definition())])
        .await
        .unwrap();
    store.observe("node-a", &[]).await.unwrap();
    let page = store
        .query_catalog(AgentCatalogParams {
            agent_id: None,
            user_id: "user-a".into(),
            scope: crate::node::NodeListScope::Embedded,
            node_id: None,
            local_alias: None,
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
    store
        .observe("node-a", &[observation(&first), observation(&second)])
        .await
        .unwrap();
    let mut first_observation = observation(&first);
    first_observation.provider_available = false;
    store
        .save_definition(
            "user-a",
            &AgentRef {
                node_id: "node-a".into(),
                agent_id: "alpha".into(),
            },
            &first_observation,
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
        node_id: None,
        local_alias: None,
        query: None,
        after,
        limit: 1,
    };
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,owner_user_id,created_at,updated_at) VALUES('alias','Local','remote','enabled','user-a',1,1)", &[]).await.unwrap();
    store
        .observe("alias", &[observation(&first), observation(&second)])
        .await
        .unwrap();
    let mut scoped = params(None);
    scoped.scope = crate::node::NodeListScope::Owner {
        user_id: "user-a".into(),
        include_embedded: true,
    };
    scoped.local_alias = Some("alias".into());
    let page = store.query_catalog(scoped).await.unwrap();
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].agent_ref.node_id, "node-a");
    assert!(page.next_cursor.is_some());

    let first = store.query_catalog(params(None)).await.unwrap();
    assert!(!first.data[0].available);
    assert_eq!(
        first.data[0].metadata.as_ref().unwrap().avatar,
        avatar(AgentAvatarColor::Blue)
    );
    let second = store
        .query_catalog(params(first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.data[0].agent_ref.agent_id, "beta");
    assert!(second.data[0].available);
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
        .save_definition(
            "user-a",
            &target(),
            &observation(&definition()),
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

#[tokio::test]
async fn catalog_activity_is_persisted_user_scoped_and_orders_before_pagination() {
    let (storage, store) = store().await;
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)", &[]).await.unwrap();
    let mut alpha = definition();
    alpha.agent_id = "alpha".into();
    alpha.conversation_session_id = Some("session-alpha".into());
    let mut beta = alpha.clone();
    beta.agent_id = "beta".into();
    beta.conversation_session_id = Some("session-beta".into());
    store
        .observe("node-a", &[observation(&alpha), observation(&beta)])
        .await
        .unwrap();
    for (id, agent, activity) in [
        ("session-alpha", "alpha", "1000"),
        ("session-beta", "beta", "2000"),
    ] {
        storage.execute("INSERT INTO sessions(session_key,agent_id,execution_node_id,workspace_id,user_id,source_type,source_provider,environment_json,conf_json,usage_json,created_at,last_activity) VALUES(?,?,'node-a','workspace','user-a','http','http','null','{}','{}',1,?)", &[id,agent,activity]).await.unwrap();
    }
    let params = |user: &str, after| AgentCatalogParams {
        agent_id: None,
        user_id: user.into(),
        scope: crate::node::NodeListScope::Embedded,
        node_id: None,
        local_alias: None,
        query: None,
        after,
        limit: 1,
    };
    let reloaded = StorageAgentMetadataStore::new(storage);
    let first = reloaded
        .query_catalog(params("user-a", None))
        .await
        .unwrap();
    assert_eq!(
        (
            first.data[0].agent_ref.agent_id.as_str(),
            first.data[0].activity.clone()
        ),
        (
            "beta",
            Some(talos_types::AgentActivity {
                last_activity_at: 2
            })
        )
    );
    let second = reloaded
        .query_catalog(params("user-a", first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.data[0].agent_ref.agent_id, "alpha");
    let other = reloaded
        .query_catalog(params("user-b", None))
        .await
        .unwrap();
    assert_eq!(other.data[0].activity, None);
}

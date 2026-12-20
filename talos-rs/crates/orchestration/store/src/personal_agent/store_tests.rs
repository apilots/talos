use super::*;
use talos_storage::SqliteStorage;
use talos_types::{AgentDefinitionInfo, AgentProviderKind};

async fn store() -> (Arc<SqliteStorage>, StorageAgentMetadataStore) {
    let storage = crate::in_memory_storage().await.unwrap();
    (storage.clone(), StorageAgentMetadataStore::new(storage))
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
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)",&[]).await.unwrap();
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
        })
        .await
        .unwrap();
    assert!(page.is_empty());
    let retired: i64 = sqlx::query_scalar(
        "SELECT retired FROM agent_bindings WHERE node_id='node-a' AND agent_id='reviewer'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(retired, 1);
}

#[tokio::test]
async fn catalog_filters_without_crossing_owner_scope() {
    let (storage, store) = store().await;
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)", &[]).await.unwrap();
    let mut first = definition();
    first.agent_id = "alpha".into();
    let mut second = definition();
    second.agent_id = "beta".into();
    second.name = "Beta".into();
    store
        .observe("node-a", &[observation(&first), observation(&second)])
        .await
        .unwrap();
    let params = || AgentCatalogParams {
        agent_id: None,
        user_id: "user-a".into(),
        scope: crate::node::NodeListScope::Embedded,
        node_id: None,
        local_alias: None,
    };
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,owner_user_id,created_at,updated_at) VALUES('alias','Local','remote','enabled','user-a',1,1)", &[]).await.unwrap();
    store
        .observe("alias", &[observation(&first), observation(&second)])
        .await
        .unwrap();
    let mut scoped = params();
    scoped.scope = crate::node::NodeListScope::Owner {
        user_id: "user-a".into(),
        include_embedded: true,
    };
    scoped.local_alias = Some("alias".into());
    let page = store.query_catalog(scoped).await.unwrap();
    assert_eq!(page.len(), 2);
    assert!(page.iter().all(|(node, _)| node == "node-a"));
    assert_eq!(page[0].1.agent_id, "alpha");
    assert_eq!(page[1].1.agent_id, "beta");
    let mut unowned = params();
    unowned.scope = crate::node::NodeListScope::Owner {
        user_id: "user-b".into(),
        include_embedded: false,
    };
    assert!(store.query_catalog(unowned).await.unwrap().is_empty());
}

#[tokio::test]
async fn catalog_only_authorizes_the_owners_conversations() {
    let (storage, store) = store().await;
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,status,created_at,updated_at) VALUES('node-a','Local','embedded','enabled',1,1)", &[]).await.unwrap();
    let mut alpha = definition();
    alpha.agent_id = "alpha".into();
    alpha.conversation_session_id = Some("session-alpha".into());
    let mut beta = alpha.clone();
    beta.agent_id = "beta".into();
    beta.name = "Beta".into();
    beta.conversation_session_id = Some("session-beta".into());
    store
        .observe("node-a", &[observation(&alpha), observation(&beta)])
        .await
        .unwrap();
    for (id, agent, activity) in [
        ("session-alpha", "alpha", "1000"),
        ("session-beta", "beta", "2000"),
    ] {
        storage.execute("INSERT INTO sessions(session_key,agent_id,execution_node_id,workspace_id,user_id,source_type,source_provider,created_at,last_activity) VALUES(?,?,'node-a','workspace','user-a','http','http',1,?)", &[id,agent,activity]).await.unwrap();
    }
    let params = |user: &str| AgentCatalogParams {
        agent_id: None,
        user_id: user.into(),
        scope: crate::node::NodeListScope::Embedded,
        node_id: None,
        local_alias: None,
    };
    let reloaded = StorageAgentMetadataStore::new(storage);
    let own = reloaded.query_catalog(params("user-a")).await.unwrap();
    assert_eq!(own.len(), 2);
    assert!(own.iter().all(|(_, b)| b.generation == Some(0)));
    let other = reloaded.query_catalog(params("user-b")).await.unwrap();
    assert_eq!(other.len(), 2);
    assert!(other.iter().all(|(_, b)| b.generation.is_none()));
}

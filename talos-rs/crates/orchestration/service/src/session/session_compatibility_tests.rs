use super::*;
use agent_protocol::AgentDefinitionObservation;
use talos_storage::SqliteStorage;
use talos_store::{personal_agent::StorageAgentMetadataStore, session::DatabaseSessionStore};
use talos_types::{AgentProviderKind, AgentRef};

#[tokio::test]
async fn session_projection_preserves_ordinary_wire_and_retired_personal_identity() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    crate::test_support::run_test_migrations(storage.pool()).await;
    let service = crate::test_support::session_service(
        Arc::new(DatabaseSessionStore::new(storage.clone()).await.unwrap()),
        Arc::new(MockProjectStore::new()),
        config_with_model("anthropic", "default-model"),
    )
    .await;
    let session = service
        .create_session(create_session_params(source(), "custom-route", None))
        .await
        .unwrap();
    let ordinary = service.session_info(&session).await.unwrap();
    assert_eq!(ordinary.agent_id, None);
    assert!(serde_json::to_value(&ordinary)
        .unwrap()
        .get("agentId")
        .is_none());

    let catalog = StorageAgentMetadataStore::new(storage);
    let target = AgentRef {
        node_id: session.execution_node_id.clone(),
        agent_id: session.agent_id.clone(),
    };
    catalog
        .observe(
            &target.node_id,
            &[AgentDefinitionObservation {
                agent_id: target.agent_id.clone(),
                conversation_session_id: Some(session.id.clone()),
                name: "Personal Agent".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available: true,
                definition_revision: 1,
                system: false,
            }],
        )
        .await
        .unwrap();
    catalog.retire_definition(&target).await.unwrap();

    let personal = service.session_info(&session).await.unwrap();
    assert_eq!(personal, ordinary);
    let listed = service
        .list_sessions(SessionQuery::default(), false)
        .await
        .unwrap();
    assert_eq!(listed, vec![ordinary.clone()]);
    let listed_with_identity = service
        .list_sessions(SessionQuery::default(), true)
        .await
        .unwrap();
    let mut expected = ordinary;
    expected.agent_id = Some(target.agent_id);
    assert_eq!(listed_with_identity, vec![expected]);
}

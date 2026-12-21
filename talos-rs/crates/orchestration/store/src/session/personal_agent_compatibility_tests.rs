use super::*;
use crate::personal_agent::StorageAgentMetadataStore;
use agent_protocol::AgentDefinitionObservation;
use talos_types::{AgentProviderKind, AgentRef};

#[tokio::test]
async fn personal_conversation_identity_uses_exact_durable_binding_after_retirement() {
    let sessions = store().await;
    sessions.storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,created_at,updated_at) VALUES('embedded','Embedded','embedded',0,0)", &[]).await.unwrap();
    let catalog = StorageAgentMetadataStore::new(sessions.storage.clone());
    let target = AgentRef {
        node_id: "embedded".into(),
        agent_id: "agent-a".into(),
    };
    let mut session = record("personal-session", "user-1", None, None);
    assert!(!sessions
        .is_personal_agent_conversation(&session)
        .await
        .unwrap());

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
    assert!(sessions
        .is_personal_agent_conversation(&session)
        .await
        .unwrap());

    // A different Session, Worker or routed Agent must retain the ordinary legacy wire shape.
    for (node, agent, id) in [
        ("embedded", "agent-a", "ordinary-session"),
        ("other-node", "agent-a", "personal-session"),
        ("embedded", "other-agent", "personal-session"),
    ] {
        session.execution_node_id = node.into();
        session.agent_id = agent.into();
        session.id = id.into();
        assert!(!sessions
            .is_personal_agent_conversation(&session)
            .await
            .unwrap());
    }

    session = record("personal-session", "user-1", None, None);
    catalog.retire_definition(&target).await.unwrap();
    let reloaded = DatabaseSessionStore::new(sessions.storage.clone())
        .await
        .unwrap();
    assert!(reloaded
        .is_personal_agent_conversation(&session)
        .await
        .unwrap());
}

#[tokio::test]
async fn custom_static_route_keeps_ordinary_session_identity() {
    let sessions = store().await;
    sessions.storage.execute("INSERT INTO agent_nodes(node_id,display_name,mode,created_at,updated_at) VALUES('embedded','Embedded','embedded',0,0)", &[]).await.unwrap();
    let catalog = StorageAgentMetadataStore::new(sessions.storage.clone());
    let session = record("ordinary-session", "user-1", None, None);
    catalog
        .observe(
            &session.execution_node_id,
            &[AgentDefinitionObservation {
                agent_id: session.agent_id.clone(),
                conversation_session_id: None,
                name: "Custom static route".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available: true,
                definition_revision: 1,
                system: false,
            }],
        )
        .await
        .unwrap();
    assert!(!sessions
        .is_personal_agent_conversation(&session)
        .await
        .unwrap());
}

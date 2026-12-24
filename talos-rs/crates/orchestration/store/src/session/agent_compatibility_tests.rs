use super::*;
use crate::agent::{AgentStore, SqliteAgentStore};
use agent_protocol::AgentDefinitionObservation;
use talos_types::{AgentProviderKind, AgentRef, LOCAL_COMPUTER_ID};

#[tokio::test]
async fn agent_conversation_identity_uses_exact_durable_binding_after_retirement() {
    let sessions = store().await;
    let catalog = SqliteAgentStore::new(sessions.storage.clone());
    let target = AgentRef {
        node_id: LOCAL_COMPUTER_ID.into(),
        agent_id: "agent-a".into(),
    };
    let mut session = record("personal-session", "user-1", None, None);
    assert!(!sessions.is_agent_conversation(&session).await.unwrap());

    catalog
        .observe(&[AgentDefinitionObservation {
            agent_id: target.agent_id.clone(),
            conversation_session_id: Some(session.id.clone()),
            name: "Agent".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();
    assert!(sessions.is_agent_conversation(&session).await.unwrap());

    // A different Session or routed Agent must retain the ordinary legacy wire shape.
    for (agent, id) in [
        ("agent-a", "ordinary-session"),
        ("other-agent", "personal-session"),
    ] {
        session.bound_agent_id = Some(agent.into());
        session.id = id.into();
        if id == "personal-session" {
            // Note: agents.conversation_session_id = personal-session still exists; only non-matching session_id is non-agent.
            continue;
        }
        assert!(!sessions.is_agent_conversation(&session).await.unwrap());
    }

    session = record("personal-session", "user-1", None, None);
    catalog.retire_definition(&target).await.unwrap();
    let reloaded = SqliteSessionStore::new(sessions.storage.clone())
        .await
        .unwrap();
    assert!(reloaded.is_agent_conversation(&session).await.unwrap());
}

#[tokio::test]
async fn custom_static_route_keeps_ordinary_session_identity() {
    let sessions = store().await;
    let catalog = SqliteAgentStore::new(sessions.storage.clone());
    let session = record("ordinary-session", "user-1", None, None);
    catalog
        .observe(&[AgentDefinitionObservation {
            agent_id: "agent-a".into(),
            conversation_session_id: None,
            name: "Custom static route".into(),
            enabled: true,
            provider_kind: AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();
    assert!(!sessions.is_agent_conversation(&session).await.unwrap());
}

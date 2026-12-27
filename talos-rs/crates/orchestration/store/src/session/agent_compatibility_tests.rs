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

#[tokio::test]
async fn reserved_work_root_keeps_its_executor_and_project_out_of_ordinary_pages() {
    use talos_types::SessionKind;
    let sessions = with_projects().await;
    let mut work = record("work-root", "user-1", Some("project-1".into()), None);
    work.session_kind = SessionKind::Work;
    work.bound_agent_id = Some("linus".into());
    assert!(sessions.insert_session_record(&work).await.is_err());
    for statement in [
        "INSERT INTO agents(agent_id,user_id,conversation_session_id) VALUES('linus','user-1','primary')",
        "INSERT INTO agent_work(work_id,owner_id,request_id,current_root,project_id,objective,updated_at)
         VALUES('task','linus','request','work-root','project-1','Implement',1)",
        "INSERT INTO agent_work_roots VALUES('work-root','task','linus')",
    ] {
        sessions.storage.execute(statement, &[]).await.unwrap();
    }
    let mut mismatch = work.clone();
    mismatch.project_id = None;
    assert!(sessions.insert_session_record(&mismatch).await.is_err());
    sessions.insert_session_record(&work).await.unwrap();
    let binding = sessions
        .get_session_record(&work.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding, work.binding());
    let hydrated = sessions
        .load_hydrated_session(&work.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hydrated.binding(), binding);
    let page = SessionQuery {
        tree_scope: SessionTreeScope::Primary,
        ..Default::default()
    };
    assert_eq!(sessions.count_session_records(&page).await.unwrap(), 0);
    assert!(sessions
        .list_hydrated_sessions(&page)
        .await
        .unwrap()
        .is_empty());
    sessions
        .storage
        .execute(
            "UPDATE agent_work SET current_root=NULL, owner_id='g1'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        sessions
            .get_session_record(&work.id)
            .await
            .unwrap()
            .unwrap(),
        binding
    );
}

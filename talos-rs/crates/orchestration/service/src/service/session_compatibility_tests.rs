use super::*;
use talos_store::session::SessionRecord;
use talos_types::{AgentProviderKind, SessionGetRequest};

#[tokio::test]
async fn ordinary_acp_route_is_always_present_but_other_agent_identities_are_opt_in() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("user-1");
    let ordinary = service
        .access
        .create_session(
            &actor,
            create_session_params("ordinary-session", request_source(), None),
        )
        .await
        .unwrap();
    let mut personal = ordinary.clone();
    personal.id = "personal-session".into();
    personal.agent_id = "reviewer".into();
    service
        .sessions
        .save_initial_settings(&personal, &personal.user_id)
        .await
        .unwrap();
    store.insert_session_record(&personal).await.unwrap();

    let mut acp = ordinary.clone();
    acp.id = "acp-session".into();
    acp.agent_id = AgentProviderKind::Codex.session_agent_id().unwrap().into();
    service
        .sessions
        .save_initial_settings(&acp, &acp.user_id)
        .await
        .unwrap();
    store.insert_session_record(&acp).await.unwrap();

    let expected_legacy_identity =
        |record: &SessionRecord| (record.id == acp.id).then(|| acp.agent_id.clone());
    for record in [&ordinary, &personal, &acp] {
        let legacy = service.get_session(&actor, &record.id).await.unwrap();
        let identity = expected_legacy_identity(record);
        assert_eq!(legacy.agent_id, identity);
        assert_eq!(
            serde_json::to_value(&legacy).unwrap().get("agentId"),
            identity.map(serde_json::Value::String).as_ref(),
        );
        let with_identity = service
            .get_session_with_options(
                &actor,
                SessionGetRequest {
                    passive: false,
                    session_id: record.id.clone(),
                    include_agent_identity: true,
                },
            )
            .await
            .unwrap();
        let mut expected = legacy;
        expected.agent_id = Some(record.agent_id.clone());
        assert_eq!(with_identity, expected);
    }

    // Mutation responses also replace cached Session details. Keep the system route in them.
    let patched = service
        .patch_session(
            &actor,
            &acp.id,
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched.agent_id.as_deref(), Some(acp.agent_id.as_str()));
    let reopened = service.get_session(&actor, &acp.id).await.unwrap();
    assert_eq!(reopened.agent_id, patched.agent_id);

    for (record, other) in [(&ordinary, &acp), (&acp, &ordinary)] {
        let mut request = start_turn_request(&record.id, "must not change provider");
        request.agent_id = Some(other.agent_id.clone());
        let error = service
            .start_turn(&actor, request_source(), request, None)
            .await
            .unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
        assert!(error
            .to_string()
            .contains("Session Agent binding is immutable"));
    }

    let legacy = service
        .list_sessions(&actor, SessionListRequest::default())
        .await
        .unwrap();
    assert_eq!(legacy.sessions.len(), 3);
    let with_identity = service
        .list_sessions(
            &actor,
            SessionListRequest {
                include_agent_identity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut expected = legacy;
    for entry in &mut expected.sessions {
        let record = [&ordinary, &personal, &acp]
            .into_iter()
            .find(|record| record.id == entry.session.id)
            .unwrap();
        let identity = expected_legacy_identity(record);
        assert_eq!(entry.session.agent_id, identity);
        assert_eq!(
            serde_json::to_value(&*entry).unwrap().get("agentId"),
            identity.map(serde_json::Value::String).as_ref(),
        );
        entry.session.agent_id = Some(record.agent_id.clone());
    }
    assert_eq!(with_identity, expected);
}

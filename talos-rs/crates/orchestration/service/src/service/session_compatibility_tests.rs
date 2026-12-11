use super::*;
use talos_types::SessionGetRequest;

#[tokio::test]
async fn mixed_session_reads_include_agent_identity_only_after_explicit_opt_in() {
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        configured_test_config(),
    )
    .await;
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
    store.insert_session_record(&personal).await.unwrap();

    for record in [&ordinary, &personal] {
        let legacy = service.get_session(&actor, &record.id).await.unwrap();
        assert_eq!(legacy.agent_id, None);
        assert!(serde_json::to_value(&legacy)
            .unwrap()
            .get("agentId")
            .is_none());
        let with_identity = service
            .get_session_with_options(
                &actor,
                SessionGetRequest {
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

    let legacy = service
        .list_sessions(&actor, SessionListRequest::default())
        .await
        .unwrap();
    assert_eq!(legacy.sessions.len(), 2);
    for entry in &legacy.sessions {
        assert_eq!(entry.session.agent_id, None);
        assert!(serde_json::to_value(entry)
            .unwrap()
            .get("agentId")
            .is_none());
    }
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
        entry.session.agent_id = Some(if entry.session.id == ordinary.id {
            ordinary.agent_id.clone()
        } else {
            personal.agent_id.clone()
        });
    }
    assert_eq!(with_identity, expected);
}

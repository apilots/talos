use super::*;
use talos_agent_api::{
    AgentNativeArchiveFilter, AgentNativeSessionCommand, AgentNativeSessionInfo,
    AgentNativeSessionResult, NativeSessionRequest, SessionCreateRequest,
};

fn empty_session_request(session_id: &str, directory: std::path::PathBuf) -> SessionCreateRequest {
    SessionCreateRequest {
        node_id: None,
        session_id: session_id.into(),
        model_selection: None,
        user_permission_mode: None,
        project_id: None,
        current_directory: Some(directory),
    }
}

#[tokio::test]
async fn native_session_creation_is_empty_and_management_uses_saved_owner_and_directory() {
    let (service, store, journal) = test_application_with_worker(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::StartFailed,
        }),
        Arc::new(TestAgentCoordinator {
            cancel_mode: TestCancelMode::Cancelled,
            cancelled_turn_ids: Arc::default(),
            compaction_usage: Default::default(),
            compaction_error: None,
        }),
        configured_test_config(),
    )
    .await;
    let directory = tempfile::tempdir().unwrap();
    let actor = Actor::regular("member-user");
    let session = service
        .create_session(
            &actor,
            request_source(),
            empty_session_request("native-empty", directory.path().into()),
        )
        .await
        .unwrap();
    assert_eq!(session.message_count, 0);
    assert_eq!(session.user_id, actor.user_id);
    let record = store
        .get_session_record(&session.id)
        .await
        .unwrap()
        .unwrap();
    let context = service
        .sessions
        .build_agent_session_context(&record)
        .await
        .unwrap();
    assert_eq!(journal.execution_state(&context).await.unwrap(), None);

    let request = NativeSessionRequest {
        session_id: session.id.clone(),
        command: AgentNativeSessionCommand::List {
            cursor: Some(String::new()),
            archived: Some(AgentNativeArchiveFilter::Include),
        },
    };
    assert!(service
        .manage_native_session(&Actor::regular("foreign-user"), request.clone())
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    let managed = {
        let node_gate = service.execution_gate.for_node(&record.execution_node_id);
        let _interaction_guard = node_gate.clone().read_owned().await;
        let writer = node_gate.write_owned();
        tokio::pin!(writer);
        // Queue a configuration writer behind the in-flight response read guard.
        // Another read would now wait for that writer under Tokio's fair lock policy.
        assert!(futures_util::poll!(writer.as_mut()).is_pending());
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            service.manage_native_session(&actor, request),
        )
        .await
        .expect("Native management must not join the node configuration lock queue")
        .unwrap()
    };
    assert_eq!(
        managed,
        AgentNativeSessionResult::List {
            data: vec![AgentNativeSessionInfo {
                session_id: "saved-native-session".into(),
                cwd: session
                    .current_directory
                    .clone()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                additional_directories: Vec::new(),
                title: Some("Native history".into()),
                updated_at: Some("2026-12-02T12:34:56.123456+08:00".into()),
                archived: Some(false),
            }],
            next_cursor: Some("next-native-page".into()),
        }
    );
    let replay = journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: context,
            after_cursor: None,
            limit: 10,
        })
        .await
        .unwrap();
    assert!(replay.events.is_empty());
    assert_eq!(replay.active_turn, None);
    assert_eq!(
        service
            .get_session(&actor, &session.id)
            .await
            .unwrap()
            .message_count,
        0
    );
}

#[tokio::test]
async fn native_session_creation_rejects_missing_identity_without_materializing_session() {
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::StartFailed,
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let error = service
        .create_session(
            &actor,
            request_source(),
            empty_session_request(" ", std::env::temp_dir()),
        )
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert!(store.get_session_record(" ").await.unwrap().is_none());
}

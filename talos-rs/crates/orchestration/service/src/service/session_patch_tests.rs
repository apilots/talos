use super::*;

#[tokio::test]
async fn personal_conversation_rejects_directory_writes_before_persistence() {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let (service, store) = test_application_with_storage(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::Accepted,
        }),
        Arc::new(TestAgentCoordinator {
            cancel_mode: TestCancelMode::Cancelled,
            cancelled_turn_ids: Arc::new(Mutex::new(Vec::new())),
            compaction_usage: TokenUsage::default(),
            compaction_error: None,
        }),
        configured_test_config(),
        None,
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let session_id = "personal-conversation";
    service
        .create_session(
            &actor,
            create_session_params(session_id, request_source(), None),
        )
        .await
        .unwrap();
    let original = store.get_session_record(session_id).await.unwrap().unwrap();
    talos_store::personal_agent::StorageAgentMetadataStore::new(storage)
        .observe(
            &original.execution_node_id,
            &[agent_protocol::AgentDefinitionObservation {
                agent_id: original.agent_id.clone(),
                conversation_session_id: Some(session_id.into()),
                name: "Personal Agent".into(),
                enabled: true,
                provider_kind: talos_types::AgentProviderKind::Kernel,
                definition_revision: 1,
                system: false,
            }],
        )
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let patch_error = service
        .patch_session(
            &actor,
            session_id,
            SessionPatch {
                current_directory: Some(talos_types::OptionalCurrentDirectoryPatch::Set {
                    path: directory.path().into(),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(patch_error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        store.get_session_record(session_id).await.unwrap().unwrap(),
        original
    );
    let mut request = start_turn_request(session_id, "attempt directory binding");
    request.current_directory = Some(directory.path().into());
    let start_error = service
        .start_turn(&actor, request_source(), request, None)
        .await
        .unwrap_err();
    assert!(start_error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        store.get_session_record(session_id).await.unwrap().unwrap(),
        original
    );

    service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(session_id, "continue"),
            None,
        )
        .await
        .unwrap();
    assert!(store
        .get_session_record(session_id)
        .await
        .unwrap()
        .unwrap()
        .current_directory
        .is_none());

    // A different Session on the same Agent keeps its normal directory behavior.
    service
        .create_session(
            &actor,
            create_session_params("ordinary-session", request_source(), None),
        )
        .await
        .unwrap();
    let patched = service
        .patch_session(
            &actor,
            "ordinary-session",
            SessionPatch {
                current_directory: Some(talos_types::OptionalCurrentDirectoryPatch::Set {
                    path: directory.path().into(),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        patched.current_directory,
        Some(directory.path().canonicalize().unwrap())
    );
}

#[tokio::test]
async fn patch_session_updates_permission_mode_when_idle() {
    let (service, _store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::StartFailed,
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_session(
            &actor,
            create_session_params("session-patch-permission", request_source(), None),
        )
        .await
        .expect("session should be created");

    let patched = service
        .patch_session(
            &actor,
            "session-patch-permission",
            SessionPatch {
                conf: Some(talos_types::SessionConf {
                    user_permission_mode: Some(talos_types::UserPermissionMode::AskForApproval),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect("idle session patch should succeed");

    assert_eq!(
        patched.effective_mode,
        talos_types::UserPermissionMode::AskForApproval
    );
    let session = service
        .get_session(&actor, "session-patch-permission")
        .await
        .expect("patched session should be readable");
    assert_eq!(
        session.effective_mode,
        talos_types::UserPermissionMode::AskForApproval
    );
}

#[tokio::test]
async fn patch_session_rejects_running_active_turn() {
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::StartFailed,
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_session(
            &actor,
            create_session_params("session-patch-active", request_source(), None),
        )
        .await
        .expect("session should be created");
    let identity = talos_agent_api::AgentTurnRef::new("session-patch-active", "turn-existing");
    let message = crate::turn::completed_agent_user_input(
        &identity.turn_id,
        "message-existing",
        crate::test_support::test_user_input("active"),
        1,
    )
    .expect("canonical User message should be valid");
    crate::test_support::commit_test_running_turn(store.as_ref(), identity, message).await;

    let error = service
        .patch_session(&actor, "session-patch-active", SessionPatch::default())
        .await
        .expect_err("active session patch should be rejected");

    assert!(error.is_code(talos_error::ErrorCode::ActiveTurnRunning));
}

#[tokio::test]
async fn patch_session_toggles_pinned_while_active_turn_is_running_without_updating_last_activity()
{
    let (service, store) = test_application(
        Arc::new(TestAgentExecution {
            mode: TestAgentExecutionMode::StartFailed,
        }),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let created = service
        .create_session(
            &actor,
            create_session_params("session-pin-active", request_source(), None),
        )
        .await
        .expect("session should be created");
    assert!(!created.pinned);

    let identity = talos_agent_api::AgentTurnRef::new("session-pin-active", "turn-existing");
    let message = crate::turn::completed_agent_user_input(
        &identity.turn_id,
        "message-existing",
        crate::test_support::test_user_input("active"),
        1,
    )
    .expect("canonical User message should be valid");
    crate::test_support::commit_test_running_turn(store.as_ref(), identity, message).await;

    let pinned = service
        .patch_session(
            &actor,
            "session-pin-active",
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .expect("pinning an active session should succeed");
    assert!(pinned.pinned);
    assert_eq!(pinned.last_activity, created.last_activity);

    let unpinned = service
        .patch_session(
            &actor,
            "session-pin-active",
            SessionPatch {
                pinned: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("unpinning an active session should succeed");
    assert!(!unpinned.pinned);
    assert_eq!(unpinned.last_activity, created.last_activity);
}

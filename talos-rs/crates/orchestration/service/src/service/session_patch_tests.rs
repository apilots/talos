use super::*;
use talos_storage::Storage;
use talos_store::agent::AgentStore;

#[tokio::test]
async fn personal_conversation_rejects_directory_writes_before_persistence() {
    use crate::runtime::host::tests::UnusedFiles;
    use crate::runtime::{ExecutionRuntime, SessionResources};

    let home = tempfile::tempdir().unwrap();
    let session_id = "personal-conversation";
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    config
        .agent
        .agents
        .push(talos_config::AgentDefinitionConfig {
            id: "agent-a".into(),
            name: "Agent".into(),
            enabled: true,
            conversation_session_id: Some(session_id.into()),
            workspace_scope: talos_config::AgentWorkspaceScope::Agent,
            ..Default::default()
        });
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    let runtime = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();

    let storage = Arc::new(SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(runtime.execution_store().as_ref()).clone(),
    ));
    let (service, store) = test_application_with_storage(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        config,
        Some(runtime.environment()),
        storage.clone(),
    )
    .await;
    let actor = Actor::regular("member-user");
    storage.execute("INSERT INTO agent_nodes(node_id,display_name,created_at,updated_at) VALUES('local','Local',0,0)", &[]).await.unwrap();
    talos_store::agent::SqliteAgentStore::new(storage)
        .observe(&[agent_protocol::AgentDefinitionObservation {
            agent_id: "agent-a".into(),
            conversation_session_id: Some(session_id.into()),
            name: "Agent".into(),
            enabled: true,
            provider_kind: talos_types::AgentProviderKind::Kernel,
            provider_available: true,
            definition_revision: 1,
            system: false,
        }])
        .await
        .unwrap();
    let mut init = create_session_params(session_id, request_source(), None);
    init.provider_kind = None;
    init.node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
    service.create_session(&actor, init).await.unwrap();
    let original = store.get_session_record(session_id).await.unwrap().unwrap();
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
    assert!(
        patch_error.is_code(talos_error::ErrorCode::InvalidRequest),
        "patch_error={patch_error}"
    );
    assert_eq!(
        store.get_session_record(session_id).await.unwrap().unwrap(),
        original
    );
    let mut request = start_turn_request(session_id, "attempt directory binding");
    request.provider_kind = None;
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

    let mut cont = start_turn_request(session_id, "continue");
    cont.provider_kind = None;
    service
        .start_turn(&actor, request_source(), cont, None)
        .await
        .unwrap();
    assert!(service
        .get_session(&actor, session_id)
        .await
        .unwrap()
        .current_directory
        .is_none());

    // A different Session on the same Agent keeps its normal directory behavior.
    service
        .create_http_session(&actor, "ordinary-session")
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
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn patch_session_updates_permission_mode_when_idle() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-patch-permission")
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
        Some(talos_types::UserPermissionMode::AskForApproval)
    );
    service
        .patch_session(
            &actor,
            "session-patch-permission",
            SessionPatch {
                reset_permission_mode: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let inherited = service
        .get_session(&actor, "session-patch-permission")
        .await
        .unwrap();
    assert_eq!(inherited.effective_mode, None);
    assert_eq!(inherited.model_selection, patched.model_selection);
}

#[tokio::test]
async fn patch_session_uses_execution_activity_without_a_projection() {
    let (service, _) = test_application_mode(TestAgentExecutionMode::ExecutionStateActive).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-patch-active")
        .await
        .unwrap();
    let error = service
        .patch_session(&actor, "session-patch-active", SessionPatch::default())
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::ActiveTurnRunning));
}

#[tokio::test]
async fn idle_execution_allows_binding_update() {
    let (service, _store, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-patch-active")
        .await
        .unwrap();
    assert!(journal
        .active_turn_state("session-patch-active")
        .await
        .unwrap()
        .is_none());

    let mode = talos_types::UserPermissionMode::AskForApproval;
    let updated = service
        .patch_session(
            &actor,
            "session-patch-active",
            SessionPatch {
                conf: Some(talos_types::SessionConf {
                    user_permission_mode: Some(mode),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.effective_mode, Some(mode));
}

#[tokio::test]
async fn patch_session_toggles_pinned_while_active_turn_is_running_without_updating_last_activity()
{
    let (service, store, journal) = test_application_with_execution(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    let actor = Actor::regular("member-user");
    let created = service
        .create_http_session(&actor, "session-pin-active")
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
    let events = crate::test_support::canonical_user_admission(identity.clone(), message, 1, true);
    seed_execution_fixture(&service, store.as_ref(), journal.as_ref(), events, None).await;
    assert_eq!(
        journal
            .active_turn_state(&identity.session_id)
            .await
            .unwrap()
            .unwrap()
            .0,
        identity
    );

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

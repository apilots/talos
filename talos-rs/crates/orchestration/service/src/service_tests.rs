use crate::test_support::service_fixture::*;
use crate::test_support::{run_test_migrations, start_turn_request};
use crate::{Actor, TalosService, TimelineEventService};
use std::sync::Arc;
use talos_storage::SqliteStorage;
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};

#[path = "ownership_boundary_tests.rs"]
mod ownership_boundary_tests;

#[tokio::test]
async fn first_turn_persists_selected_permission_mode() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("member-user");
    let mut request = start_turn_request("session-initial-permission", "hello");
    request.user_permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);

    service
        .start_turn(&actor, request_source(), request, None)
        .await
        .expect("first turn should create the session");

    let session = service
        .get_session(&actor, "session-initial-permission")
        .await
        .expect("created session should be readable");
    assert_eq!(
        session.effective_mode,
        Some(talos_types::UserPermissionMode::AskForApproval)
    );
}

#[tokio::test]
async fn delete_session_clears_its_message_queue() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-delete-queue")
        .await
        .expect("session should be created");
    service
        .message_queue
        .add(
            "session-delete-queue",
            crate::test_support::test_user_input("waiting"),
        )
        .expect("queued message should be added");

    let ack = service
        .delete_session(&actor, "session-delete-queue")
        .await
        .expect("session should be deleted");

    assert!(ack);
    assert_eq!(
        service
            .message_queue
            .list("session-delete-queue")
            .expect("deleted session queue should list")
            .messages,
        Vec::new()
    );
}

#[tokio::test]
async fn existing_session_start_turn_applies_model_selection_before_dispatch() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::ExecutionFailed),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-model-ref")
        .await
        .expect("session should be created");

    let mut request = start_turn_request("session-model-ref", "hello");
    request.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));
    let _ = service
        .start_turn(&actor, request_source(), request, None)
        .await;

    let session = service
        .get_session(&actor, "session-model-ref")
        .await
        .expect("session should still be readable");
    assert_eq!(session.model_selection.model_ref.provider, "anthropic");
    assert_eq!(session.model_selection.model_ref.id, "turn-model");
}

#[tokio::test]
async fn start_replay_returns_before_reapplying_session_metadata() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-start-replay")
        .await
        .unwrap();
    let mut request = start_turn_request("session-start-replay", "hello");
    request.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));

    let first = service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("start-replay-key".to_string()),
        )
        .await
        .unwrap();
    let replay = service
        .start_turn(
            &actor,
            request_source(),
            request,
            Some("start-replay-key".to_string()),
        )
        .await
        .unwrap();

    assert_eq!(replay, first);
}

#[tokio::test]
async fn start_key_rejects_different_metadata_before_session_patch() {
    let (service, _store) = test_application(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        configured_test_config_with_turn_model(),
    )
    .await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-start-conflict")
        .await
        .unwrap();
    let request = start_turn_request("session-start-conflict", "hello");
    service
        .start_turn(
            &actor,
            request_source(),
            request.clone(),
            Some("start-conflict-key".to_string()),
        )
        .await
        .unwrap();
    let mut conflicting = request;
    conflicting.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".to_string(),
            id: "turn-model".to_string(),
        },
    ));

    let error = service
        .start_turn(
            &actor,
            request_source(),
            conflicting,
            Some("start-conflict-key".to_string()),
        )
        .await
        .expect_err("same key with different metadata must conflict");

    assert!(error.is_code(talos_error::ErrorCode::IdempotencyConflict));
}

#[tokio::test]
async fn existing_session_start_turn_does_not_change_permission_mode() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    service
        .create_http_session(&actor, "session-existing-permission")
        .await
        .expect("session should be created");

    let mut request = start_turn_request("session-existing-permission", "hello");
    request.user_permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    let _ = service
        .start_turn(&actor, request_source(), request, None)
        .await;

    let session = service
        .get_session(&actor, "session-existing-permission")
        .await
        .expect("session should remain readable");
    assert_eq!(session.effective_mode, None);
}

#[tokio::test]
async fn existing_session_start_turn_rejects_a_project_override() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::ExecutionFailed).await;
    let actor = Actor::regular("member-user");
    let first_directory = tempfile::tempdir().unwrap();
    let second_directory = tempfile::tempdir().unwrap();
    let first_project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "First Project".to_string(),
                directory: first_directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let second_project = service
        .create_project(
            &actor,
            talos_types::ProjectCreateRequest {
                node_id: None,
                name: "Second Project".to_string(),
                directory: second_directory.path().to_path_buf(),
            },
        )
        .await
        .unwrap();
    let mut params = create_session_params("session-project-binding", request_source(), None);
    params.project_id = Some(first_project.project_id.clone());
    service
        .create_session(&actor, params)
        .await
        .expect("project session should be created");

    let mut request = start_turn_request("session-project-binding", "hello");
    request.project_id = Some(second_project.project_id);
    let error = service
        .start_turn(&actor, request_source(), request, None)
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    assert_eq!(
        service
            .get_session(&actor, "session-project-binding")
            .await
            .unwrap()
            .project_id,
        Some(first_project.project_id)
    );
}

#[tokio::test]
async fn live_attachment_rejects_foreign_and_duplicate_hosts_without_replacing_services() {
    use crate::test_support::turn::TestDefinitionsRuntime;
    use talos_store::node::NodeStore;

    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    let runtime = TestDefinitionsRuntime::open(home.path(), config.clone()).await;
    let storage = Arc::new(SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(&runtime.store).clone(),
    ));
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let projects = Arc::new(SqliteProjectStore::new(storage).await.unwrap());
    let auth = Arc::new(TestAuthService);
    let assemble = |caps| {
        TalosService::with_execution_capabilities(
            crate::NodeAccess::local(nodes.clone(), Default::default()),
            sessions.clone(),
            projects.clone(),
            Arc::new(TimelineEventService::new(sessions.clone())),
            config.clone(),
            auth.clone(),
            auth.clone(),
            caps,
        )
    };
    let caps = runtime.capabilities(&uuid::Uuid::new_v4().to_string());
    let mut foreign = caps.clone();
    let crate::turns::ExecutionMode::Live { lifetime, .. } = &mut foreign.mode else {
        unreachable!()
    };
    *lifetime = Arc::new(tokio_util::sync::CancellationToken::new().drop_guard());
    assert!(assemble(foreign)
        .err()
        .unwrap()
        .is_code(ErrorCode::Conflict));
    assert!(runtime.attachment.session_automation().is_err());

    let service = assemble(caps.clone()).unwrap();
    assert!(assemble(caps).err().unwrap().is_code(ErrorCode::Conflict));
    let automation = runtime.attachment.session_automation().unwrap();
    assert!(Arc::ptr_eq(&automation, service.automation().unwrap()));
    assert!(Arc::ptr_eq(&automation.turns, service.turns()));

    let actor = Actor::regular("member-user");
    service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request("first", "hello"),
            None,
        )
        .await
        .unwrap();
    service.start_session_automation().unwrap();
    runtime.attachment.stop_automation().await.unwrap();
    assert!(!runtime.attachment.stop_token().is_cancelled());
    runtime.shutdown().await.unwrap();
    assert!(runtime.attachment.session_automation().is_err());
    assert!(service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request("second", "hello"),
            None
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
}

#[tokio::test]
async fn management_only_mode_serves_catalog_and_rejects_turns_without_journal_or_binding_changes()
{
    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    {
        use talos_store::node::NodeStore;
        node_store
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
    }
    let nodes = crate::NodeAccess::local(node_store, Default::default());
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(store.clone()));
    let home = tempfile::tempdir().unwrap();
    let config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    let manager = Arc::new(crate::computer::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        Some(home.path().to_owned()),
    ));
    let auth = Arc::new(TestAuthService);
    let service = TalosService::with_execution_capabilities(
        nodes,
        store.clone(),
        project_store,
        event_service,
        config,
        auth.clone(),
        auth,
        crate::ExecutionCapabilities::with_environment(manager),
    )
    .unwrap();
    let actor = Actor::regular("member-user");
    let mut existing = crate::test_support::test_session_record("existing-mgmt-session");
    existing.user_id = actor.user_id.clone();
    existing.conf.model_selection = Some(talos_types::ModelSelection::without_reasoning(
        talos_types::ModelRef {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-5".into(),
        },
    ));
    store.insert_session_record(&existing).await.unwrap();
    let before_existing = store
        .get_session_record(&existing.id)
        .await
        .unwrap()
        .unwrap();

    // Management and catalog endpoints succeed without execution harnesses or journal.
    assert!(!service
        .list_agent_providers(
            &actor,
            crate::GetNodeRequest {
                node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            },
        )
        .await
        .unwrap()
        .data
        .is_empty());
    assert!(service
        .list_projects(&actor, talos_types::ProjectListRequest { node_id: None })
        .await
        .is_ok());
    assert!(service
        .list_sessions(&actor, talos_types::SessionListRequest::default())
        .await
        .is_ok());

    // Turn & execution requests fail with typed ServiceUnavailable and mutate nothing.
    let err = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request("new-mgmt-turn-session", "hello"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(store
        .get_session_record("new-mgmt-turn-session")
        .await
        .unwrap()
        .is_none());

    let err = service
        .start_turn(
            &actor,
            request_source(),
            start_turn_request(&existing.id, "hello"),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert_eq!(
        store
            .get_session_record(&existing.id)
            .await
            .unwrap()
            .unwrap(),
        before_existing
    );
    assert!(service
        .compact_session(&actor, &existing.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(service
        .clear_session(&actor, &existing.id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
    assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
}

#[tokio::test]
async fn sessions_and_turns_share_one_owner_and_peer_during_admission() {
    use talos_error::{ErrorCode, SessionOwnerKind};
    use talos_run_control::SessionOwner;

    let (service, _store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let locks = tempfile::tempdir().unwrap();
    let peer = SessionOwner::new(locks.path(), SessionOwnerKind::Tui);
    let id = "shared-owner";
    service.set_session_owner(SessionOwner::new(locks.path(), SessionOwnerKind::Desktop));
    service.set_coordinator_id("local-peer".into());
    let (owner, peer_id) = {
        let ownership = service.sessions.ownership.read().unwrap();
        (ownership.owner.clone().unwrap(), ownership.peer_id.clone())
    };
    let maintenance = owner.pin(id).unwrap();
    let admission = service.turns.core.pin_session(id).unwrap().unwrap();
    assert_eq!(service.turns.core.peer_id(), peer_id);
    drop(maintenance);
    assert!(peer.pin(id).err().unwrap().is_code(ErrorCode::SessionHeld));
    drop(admission);
    peer.pin(id).unwrap();
}

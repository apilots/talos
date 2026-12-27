use crate::test_support::service_fixture::*;
use crate::{Actor, TalosService};
use talos_error::ErrorCode;
use talos_types::{SessionSendInput, SessionSendRequest};

#[tokio::test]
async fn send_checks_both_session_owners_and_execution_before_dispatch() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let alice = Actor::regular("alice");
    let bob = Actor::regular("bob");
    let target = service
        .create_session_record(
            &alice,
            create_session_params("target", request_source(), None),
        )
        .await
        .unwrap();
    service.create_http_session(&bob, "foreign").await.unwrap();
    let mut child = target.clone();
    child.id = "child".into();
    child.tree_root_session_id = Some(target.id.clone());
    store.insert_session_record(&child).await.unwrap();

    for (destination, source, expected) in [
        ("foreign", None, ErrorCode::ResourceNotFound),
        ("target", Some("foreign"), ErrorCode::ResourceNotFound),
        ("target", Some("child"), ErrorCode::InvalidRequest),
        ("child", None, ErrorCode::InvalidRequest),
    ] {
        let input = match source {
            Some(source) => SessionSendInput::Forward {
                turn: AgentTurnRef::new(source, "turn"),
                message_id: "message".into(),
            },
            None => SessionSendInput::Text {
                text: "hello".into(),
            },
        };
        let error = service
            .send_session_message(
                &alice,
                SessionSendRequest {
                    client_request_id: "request".into(),
                    session_id: destination.into(),
                    input,
                },
            )
            .await
            .unwrap_err();
        assert!(error.is_code(expected), "{destination} {source:?}: {error}");
    }
}

#[tokio::test]
async fn history_reads_session_input_provenance_from_the_execution_store() {
    let (service, _store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("member-user");
    let id = "direct-send";
    service.create_http_session(&actor, id).await.unwrap();
    let sent = service
        .send_session_message(
            &actor,
            SessionSendRequest {
                client_request_id: "send-once".into(),
                session_id: id.into(),
                input: SessionSendInput::Text {
                    text: "hello".into(),
                },
            },
        )
        .await
        .unwrap();
    let active = service
        .get_active_turn(&actor, id)
        .await
        .unwrap()
        .active_turn
        .unwrap();
    assert_eq!(active.active_turn.identity, sent.turn);
    assert!(active
        .messages
        .iter()
        .any(|message| message.message_id == sent.message_id));
    service
        .cancel_active_turn(&actor, id, &sent.turn.turn_id)
        .await
        .unwrap();
    let turn = service
        .get_session_history(
            &actor,
            talos_types::SessionHistoryRequest {
                passive: false,
                session_id: id.into(),
                cursor: None,
                sort: None,
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .data
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(turn.identity, sent.turn);
    assert_eq!(turn.session_inputs.unwrap()[0].message_id, sent.message_id);
}

#[tokio::test]
async fn send_session_message_succeeds_for_agent_scoped_workspace_and_preserves_auth() {
    use talos_store::node::NodeStore;
    use talos_types::{
        AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentProviderKind,
        AgentRef, NodeStatus, RuntimePolicy,
    };

    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    config.llm.anthropic.api_key = None;
    crate::test_support::config::configure_model(&mut config);
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();

    let runtime =
        crate::test_support::turn::TestDefinitionsRuntime::open(home.path(), config.clone()).await;

    let storage = Arc::new(
        SqliteStorage::new_with_max_connections(":memory:", 1)
            .await
            .unwrap(),
    );
    run_test_migrations(storage.pool()).await;
    let session_store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let node_store = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
    node_store
        .upsert_local(NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let project_store = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let event_service = Arc::new(TimelineEventService::new(session_store.clone()));
    let coordinator_id = uuid::Uuid::new_v4().to_string();
    let capabilities = runtime.capabilities(&coordinator_id);

    let auth = Arc::new(TestAuthService);
    let auth_service: Arc<dyn AuthService> = auth.clone();
    let user_service: Arc<dyn UserService> = auth;
    let service = TalosService::with_execution_capabilities(
        crate::NodeAccess::local(node_store, Default::default()),
        session_store,
        project_store,
        event_service,
        config.clone(),
        auth_service,
        user_service,
        capabilities,
    )
    .unwrap()
    .with_runtime_policy(RuntimePolicy::SharedServer)
    .with_agent_management(Arc::new(talos_store::agent::SqliteAgentStore::new(storage)));

    let alice = Actor::regular("alice").with_access_token("alice");
    let bob = Actor::regular("bob").with_access_token("bob");
    let agent_id = "personal-helper";
    let created = service
        .create_agent(
            &alice,
            AgentCreateRequest {
                agent_ref: AgentRef {
                    node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                    agent_id: agent_id.into(),
                },
                name: "Personal Helper".into(),
                enabled: true,
                description: "Custom agent".into(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Blue,
                },
                model_selection: None,
            },
        )
        .await
        .unwrap();
    let session_id = created.definition.conversation_session_id.unwrap();

    let mut initial = start_turn_request(&session_id, "hello agent");
    initial.provider_kind = None;
    initial.node_id = Some(talos_types::LOCAL_COMPUTER_ID.into());
    service
        .start_turn(&alice, request_source(), initial, None)
        .await
        .unwrap();

    let expected_workspace = config
        .resolve_scoped_agent_workspace(
            config.default_workspace_id(),
            &alice.user_id,
            agent_id,
            talos_config::AgentWorkspaceScope::Agent,
        )
        .unwrap();
    let saved_scope = runtime
        .execution_store()
        .session_scope(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved_scope.workspace, expected_workspace);

    let sent = service
        .send_session_message(
            &alice,
            SessionSendRequest {
                client_request_id: "personal-send-1".into(),
                session_id: session_id.clone(),
                input: SessionSendInput::Text {
                    text: "follow up".into(),
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.turn.session_id, session_id);

    let foreign = service
        .send_session_message(
            &bob,
            SessionSendRequest {
                client_request_id: "foreign-send".into(),
                session_id: session_id.clone(),
                input: SessionSendInput::Text {
                    text: "unauthorized".into(),
                },
            },
        )
        .await
        .unwrap_err();
    assert!(foreign.is_code(ErrorCode::ResourceNotFound), "{foreign}");

    for (owner, workspace_id, workspace_user_id, expected) in [
        (
            "bob",
            config.default_workspace_id(),
            "alice",
            ErrorCode::PermissionDenied,
        ),
        ("alice", "other-workspace", "alice", ErrorCode::Conflict),
        (
            "alice",
            config.default_workspace_id(),
            "bob",
            ErrorCode::Conflict,
        ),
    ] {
        let mut wrong_context = AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: AgentSessionContext::from_saved_ids(
                talos_types::AgentProviderKind::Kernel,
                Some(agent_id.to_string()),
                session_id.clone(),
                workspace_id.into(),
                workspace_user_id.into(),
            ),
            turn_id: String::new(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: None,
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: config.llm.provider.clone(),
                    id: "test-model".into(),
                },
            ),
            permission_mode: None,
        };
        wrong_context.session.workspace.root = expected_workspace.root.clone();
        let error = service
            .turns()
            .session_send_command(
                wrong_context,
                owner.into(),
                SessionSendRequest {
                    client_request_id: format!("bad-{owner}-{workspace_id}-{workspace_user_id}"),
                    session_id: session_id.clone(),
                    input: SessionSendInput::Text {
                        text: "unauthorized".into(),
                    },
                },
            )
            .await
            .unwrap_err();
        assert!(
            error.is_code(expected),
            "{owner}/{workspace_id}/{workspace_user_id}: {error}"
        );
    }

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_member_and_children_are_unavailable_to_ordinary_session_operations() {
    let (service, store) = test_application_mode(TestAgentExecutionMode::Accepted).await;
    let actor = Actor::regular("alice");
    service.create_http_session(&actor, "public").await.unwrap();
    let member = service
        .create_session_record(
            &actor,
            create_session_params("member", request_source(), None),
        )
        .await
        .unwrap();
    let mut child = member.clone();
    child.id = "child".into();
    child.tree_root_session_id = Some(member.id.clone());
    store.insert_session_record(&child).await.unwrap();
    let journal = service.sessions.execution_store.as_ref().unwrap();
    let pool = talos_store::test_fixtures::pool(journal);
    sqlx::query(
        "INSERT INTO child_sessions(session_id,root_id,agent_path,provider_kind,user_id,workspace_id,parent_json,created_at,last_activity)
         VALUES ('unprojected','member','/worker','kernel','alice','default','{}',1,1)",
    )
    .execute(pool)
    .await
    .unwrap();
    mark_private_member(journal, "member").await;

    assert_eq!(service.local_session_count(&actor).await.unwrap(), 1);
    let list = service
        .list_sessions(&actor, SessionListRequest::default())
        .await
        .unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].session.id, "public");
    for id in ["member", "child", "unprojected"] {
        let hidden = |error: TalosError| {
            assert!(error.is_code(ErrorCode::ResourceNotFound), "{id}: {error}");
        };
        hidden(service.get_session(&actor, id).await.unwrap_err());
        hidden(service.get_active_turn(&actor, id).await.unwrap_err());
        hidden(
            service
                .get_session_history(
                    &actor,
                    talos_types::SessionHistoryRequest {
                        passive: true,
                        session_id: id.into(),
                        cursor: None,
                        sort: None,
                        limit: Some(1),
                    },
                )
                .await
                .unwrap_err(),
        );
        hidden(
            service
                .patch_session(
                    &actor,
                    id,
                    SessionPatch {
                        pinned: Some(true),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err(),
        );
        hidden(service.delete_session(&actor, id).await.unwrap_err());
        hidden(
            service
                .start_turn(
                    &actor,
                    request_source(),
                    start_turn_request(id, "blocked"),
                    None,
                )
                .await
                .unwrap_err(),
        );
        for (target, input) in [
            (
                id,
                SessionSendInput::Text {
                    text: "hello".into(),
                },
            ),
            (
                "public",
                SessionSendInput::Forward {
                    turn: AgentTurnRef::new(id, "turn"),
                    message_id: "message".into(),
                },
            ),
        ] {
            hidden(
                service
                    .send_session_message(
                        &actor,
                        SessionSendRequest {
                            client_request_id: "request".into(),
                            session_id: target.into(),
                            input,
                        },
                    )
                    .await
                    .unwrap_err(),
            );
        }
        assert!(service
            .run_idle_execution_maintenance(id, |_| async { Ok(()) })
            .await
            .unwrap_err()
            .is_code(ErrorCode::SessionNotFound));
    }
}

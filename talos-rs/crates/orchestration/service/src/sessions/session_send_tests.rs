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
async fn agent_send_replays_in_the_scoped_workspace_and_denies_session_send() {
    use talos_store::node::NodeStore;
    use talos_types::{
        AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentCreateRequest, AgentProviderKind,
        AgentRef, NodeStatus, RuntimePolicy,
    };

    let home = tempfile::tempdir().unwrap();
    let mut config = configured_test_config_with_turn_model()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    config.llm.anthropic.api_key = None;
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();

    use crate::test_support::turn::{FakeMode, TestDefinitionsRuntime};
    let runtime = TestDefinitionsRuntime::with_provider(
        home.path(),
        config.clone(),
        FakeMode::Respond(|turn| {
            // First contact via agent/send, peer delivery and local Work all inherit their owner.
            assert_eq!(turn.context.model_selection.model_ref.id, "turn-model");
            let has_input = |fragment: &str| turn.initial_input.blocks.iter().any(|block| {
                matches!(&block.content, talos_agent_api::AgentMessageBlockContent::UserContent(
                    talos_types::AgentUserContent::Text { text }
                ) if text.contains(fragment))
            });
            if turn.context.session.session_kind == talos_types::SessionKind::Work {
                "private-evidence".into()
            } else if has_input("private-evidence") {
                r#"{"v":1,"action":"reply","text":"review-passed"}"#.into()
            } else if has_input("Task could not be admitted.") {
                r#"{"v":1,"action":"reply","text":"Peer unavailable"}"#.into()
            } else if has_input("review-passed") {
                r#"{"v":1,"action":"reply","text":"Finished"}"#.into()
            } else if turn.context.session.bound_agent_id.as_deref() == Some("peer-reviewer") {
                r#"{"v":1,"action":"assign","tasks":[{"title":"Peer check","objective":"Inspect"}]}"#.into()
            } else if has_input("hello") {
                r#"{"v":1,"action":"message","requests":[{"agentId":"peer-reviewer","text":"Review"}]}"#.into()
            } else {
                r#"{"v":1,"action":"reply","text":"Unexpected input"}"#.into()
            }
        }),
    ).await;
    let storage = Arc::new(SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(&runtime.store).clone(),
    ));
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
    .with_agent_runtime(runtime.agent_definitions())
    .with_agent_management(Arc::new(talos_store::agent::SqliteAgentStore::new(storage)));

    let alice = Actor::regular("alice").with_access_token("alice");
    let bob = Actor::regular("bob").with_access_token("bob");
    let agent_id = "personal-helper";
    let create = |agent_id: &str, name: &str| AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            agent_id: agent_id.into(),
        },
        name: name.into(),
        enabled: true,
        description: "Custom agent".into(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: AgentAvatar::Preset {
            shape: AgentAvatarShape::Orbit,
            color: AgentAvatarColor::Blue,
        },
        model_selection: Some(talos_types::ModelSelection::without_reasoning(
            talos_types::ModelRef {
                provider: config.llm.provider.clone(),
                id: "turn-model".into(),
            },
        )),
        team_id: None,
    };
    let created = service
        .create_agent(&alice, create(agent_id, "Personal Helper"))
        .await
        .unwrap();
    let peer = service
        .create_agent(&alice, create("peer-reviewer", "Peer Reviewer"))
        .await
        .unwrap();
    let session_id = created.definition.conversation_session_id.unwrap();

    let request = talos_types::AgentSendRequest {
        agent_ref: AgentRef {
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            agent_id: agent_id.into(),
        },
        client_request_id: "first".into(),
        text: "hello".into(),
    };
    let first = service
        .send_agent_message(&alice, request.clone())
        .await
        .unwrap();
    assert_eq!(first.session_id, session_id);
    assert_eq!(
        service
            .send_agent_message(&alice, request.clone())
            .await
            .unwrap(),
        first
    );
    assert!(service
        .send_agent_message(&bob, request.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(service
        .send_agent_message(
            &alice,
            talos_types::AgentSendRequest {
                text: "different".into(),
                ..request.clone()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::IdempotencyConflict));

    let wait_for_history = async |count: usize| {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let page = service
                    .get_session_history(
                        &alice,
                        talos_types::SessionHistoryRequest {
                            passive: false,
                            session_id: session_id.clone(),
                            cursor: None,
                            sort: None,
                            limit: Some(5),
                        },
                    )
                    .await
                    .unwrap();
                if page.data.len() >= count {
                    break serde_json::to_string(&page).unwrap();
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    };
    let public = wait_for_history(2).await;
    assert!(public.contains("Finished"), "{public}");
    assert!(
        !public.contains("private-evidence")
            && !public.contains("Inspect")
            && !public.contains("review-passed")
    );
    let work: String =
        sqlx::query_scalar("SELECT current_root FROM agent_work WHERE owner_id='peer-reviewer'")
            .fetch_one(talos_store::test_fixtures::pool(&runtime.store))
            .await
            .unwrap();
    let work_list = |agent: Option<&str>| talos_types::SessionListRequest {
        kind: Some(talos_types::SessionKind::Work),
        node_id: Some(talos_types::LOCAL_COMPUTER_ID.into()),
        bound_agent_id: agent.map(str::to_owned),
        ..Default::default()
    };
    let peer_work = work_list(Some("peer-reviewer"));
    let page = service
        .list_sessions(&alice, peer_work.clone())
        .await
        .unwrap();
    let [entry] = page.sessions.as_slice() else {
        panic!("Expected only the peer's Work")
    };
    assert_eq!(entry.session.id, work);
    assert_eq!(entry.session.title, "Peer check");
    assert!(!entry.has_active_turn && entry.session.current_directory.is_none());
    let wire = serde_json::to_string(&page).unwrap();
    assert!(!wire.contains("Inspect") && !wire.contains("private-evidence"));
    assert!(service
        .list_sessions(&bob, peer_work)
        .await
        .unwrap()
        .sessions
        .is_empty());
    assert!(service
        .list_sessions(&alice, work_list(Some(agent_id)))
        .await
        .unwrap()
        .sessions
        .is_empty());
    assert!(service
        .list_sessions(&alice, work_list(None))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(service
        .delete_session(&alice, &session_id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(service
        .delete_session(&alice, &work)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .clear_session(&alice, &work)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let retry = |id: &str| talos_types::RetryTurnRequest {
        session_id: id.to_owned(),
        input: talos_types::AgentUserInput {
            content: vec![talos_types::AgentUserContent::Text {
                text: "replace".into(),
            }],
        },
        client_message_id: "retry".into(),
        retry_of_message_id: "prior".into(),
    };
    assert!(service
        .retry_turn(&alice, retry(&work))
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .get_session_history(
            &alice,
            talos_types::SessionHistoryRequest {
                passive: false,
                session_id: work.clone(),
                cursor: None,
                sort: None,
                limit: Some(5),
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .list_artifacts(
            &alice,
            talos_types::ArtifactListRequest {
                session_id: Some(work.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(service
        .get_active_turn(&alice, &work)
        .await
        .unwrap()
        .active_turn
        .is_none());
    assert!(service
        .get_active_turn(&bob, &work)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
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
    assert_eq!(saved_scope.session_kind, talos_types::SessionKind::Primary);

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
        .unwrap_err();
    assert!(sent.is_code(ErrorCode::PermissionDenied));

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
                talos_types::SessionKind::Primary,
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

    // The existing peer Session must not bypass its newly disabled definition.
    runtime
        .agent_definitions()
        .update(
            crate::access::environment_context(&alice),
            agent_protocol::AgentDefinitionUpdateParams {
                agent_id: peer.definition.agent_id,
                expected_definition_revision: peer.definition.definition_revision,
                name: peer.definition.name,
                enabled: false,
                description: peer.definition.description,
            },
        )
        .await
        .unwrap();
    service
        .send_agent_message(
            &alice,
            talos_types::AgentSendRequest {
                client_request_id: "disabled-peer".into(),
                ..request
            },
        )
        .await
        .unwrap();
    let blocked = wait_for_history(4).await;
    assert!(service
        .retry_turn(
            &alice,
            retry(&peer.definition.conversation_session_id.unwrap())
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(blocked.contains("Peer unavailable"), "{blocked}");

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

use super::*;

#[tokio::test]
async fn management_retries_confirm_commits_without_overwriting_stale_changes() {
    use talos_types::*;
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "agent-create-retry");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let actor = talos_service::Actor::auth_disabled();
    let avatar = runtime
        .service
        .files
        .upload(
            &actor,
            FileUploadRequest {
                filename: "avatar.png".into(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
            Box::pin(futures_util::stream::iter([Ok(bytes::Bytes::from_static(
                b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            ))])),
        )
        .await
        .unwrap()
        .file;
    let request = AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            agent_id: "reviewer".into(),
        },
        name: " Reviewer ".into(),
        enabled: true,
        description: String::new(),
        provider_kind: AgentProviderKind::Kernel,
        avatar: AgentAvatar::Image {
            file_id: avatar.file_id,
        },
        model_selection: None,
    };
    // A rejected create must leave the same name available to a different Agent ID.
    let providers = runtime
        .service
        .list_agent_providers(
            &actor,
            GetNodeRequest {
                node_id: request.agent_ref.node_id.clone(),
            },
        )
        .await
        .unwrap();
    if let Some(omitted) = providers.data.iter().find(|provider| !provider.available) {
        let mut unavailable = request.clone();
        unavailable.agent_ref.agent_id = "unavailable".into();
        unavailable.provider_kind = omitted.provider_kind;
        assert!(runtime
            .service
            .create_agent(&actor, unavailable)
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::ProviderUnavailable));
    }
    let first = runtime
        .service
        .create_agent(&actor, request.clone())
        .await
        .unwrap();
    let replay = runtime
        .service
        .create_agent(&actor, request.clone())
        .await
        .unwrap();
    assert_eq!(first, replay);
    let mut changed = request;
    changed.description = "Different description.".into();
    assert!(runtime
        .service
        .create_agent(&actor, changed)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    let update = AgentUpdateRequest {
        agent_ref: first.summary.agent_ref.clone(),
        expected_definition_revision: first.definition.definition_revision,
        expected_metadata_revision: first
            .summary
            .metadata
            .as_ref()
            .map(|metadata| metadata.metadata_revision),
        name: "Updated reviewer".into(),
        enabled: true,
        description: "Updated role".into(),
        avatar: first.summary.metadata.as_ref().unwrap().avatar.clone(),
        model_selection: None,
    };
    let updated = runtime
        .service
        .update_agent(&actor, update.clone())
        .await
        .unwrap();
    assert_eq!(
        runtime
            .service
            .update_agent(&actor, update.clone())
            .await
            .unwrap(),
        updated
    );
    let mut stale = update;
    stale.description = "A different stale change".into();
    assert!(runtime
        .service
        .update_agent(&actor, stale)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(
        runtime
            .service
            .read_agent(
                &actor,
                AgentReadRequest {
                    agent_ref: first.summary.agent_ref
                }
            )
            .await
            .unwrap(),
        updated
    );
    runtime.shutdown().await.unwrap();
    std::fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn deleted_agent_keeps_history_until_owner_deletes_the_session() {
    use talos_service::Actor;
    use talos_store::session::SessionStore;
    use talos_types::*;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(request): axum::Json<serde_json::Value>| async move {
            use axum::response::IntoResponse;
            if request["stream"] != true {
                return axum::Json(serde_json::json!({
                    "id":"title", "model":"review",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"Review session"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}
                })).into_response();
            }
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Reviewed.\"}}]}\n\n",
                    "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                ),
            ).into_response()
        }),
    );
    let upstream = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "deleted-agent-history");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"local-test","model":"review","custom_providers":{
            "local-test":{"name":"Local test","protocol":"chat","base_url":endpoint,"models":[{"id":"review"}]}
        }
    })).unwrap();
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    persist_fixture_config(&config);
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let actor = Actor::auth_disabled();
    let target = AgentRef {
        node_id: talos_types::LOCAL_COMPUTER_ID.into(),
        agent_id: "reviewer".into(),
    };
    let created = runtime
        .service
        .create_agent(
            &actor,
            AgentCreateRequest {
                agent_ref: target.clone(),
                name: "Reviewer".into(),
                enabled: true,
                description: String::new(),
                provider_kind: AgentProviderKind::Kernel,
                avatar: AgentAvatar::Preset {
                    shape: AgentAvatarShape::Orbit,
                    color: AgentAvatarColor::Ink,
                },
                model_selection: None,
            },
        )
        .await
        .unwrap();
    let session_id = created.summary.conversation_session_id.as_deref().unwrap();
    runtime
        .gateway
        .start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            StartTurnRequest {
                provider_kind: None,
                node_id: Some(target.node_id.clone()),
                session_id: session_id.into(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "Review this.".into(),
                    }],
                },
                git_placement: None,
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: Some("review-request".into()),
            },
            None,
        )
        .await
        .unwrap();
    let journal = runtime.execution.as_ref().unwrap().execution_store();
    let terminal_offset = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let terminal = journal.terminal_events(session_id, None, 1).await.unwrap();
            if let Some((offset, event)) = terminal.first() {
                assert!(
                    matches!(
                        event.payload,
                        talos_agent_api::AgentEventPayload::TurnCompleted(_)
                    ),
                    "{event:?}"
                );
                break *offset;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Execution runtime did not finish the Agent turn");
    // Draining shuts down delivery permanently. This runtime must still admit deletion.
    tokio::time::timeout(Duration::from_secs(10), async {
        while talos_store::test_fixtures::delivery_cursor(&journal, session_id)
            .await
            .unwrap()
            .is_none_or(|cursor| cursor.offset < terminal_offset)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Post-turn execution delivery did not settle");
    let scope = journal.session_scope(session_id).await.unwrap().unwrap();
    assert_eq!(
        scope.bound_agent_id.as_deref(),
        Some(target.agent_id.as_str())
    );
    let history = || {
        runtime.service.recover_timeline(
            &actor,
            RecoverTimelineRequest {
                session_id: session_id.into(),
                after_event_id: None,
                replay_limit: Some(100),
            },
        )
    };
    let before = history().await.unwrap().replay.events;
    assert!(!before.is_empty());
    runtime
        .service
        .delete_agent(
            &actor,
            AgentDeleteRequest {
                agent_ref: target,
                expected_definition_revision: created.definition.definition_revision,
            },
        )
        .await
        .unwrap();
    assert!(runtime
        .service
        .delete_session(&Actor::regular("another-user"), session_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    assert_eq!(history().await.unwrap().replay.events, before);
    assert!(!journal.is_retired(session_id).await.unwrap());
    assert!(runtime
        .service
        .delete_session(&actor, session_id)
        .await
        .unwrap());
    assert!(runtime
        .host
        .stores
        .sessions
        .get_session_record(session_id)
        .await
        .unwrap()
        .is_none());
    assert!(journal.is_retired(session_id).await.unwrap());
    assert!(journal
        .read_events(agent_protocol::AgentSessionEventsParams {
            session: scope,
            after_cursor: None,
            limit: 100,
        })
        .await
        .unwrap()
        .events
        .is_empty());
    assert!(runtime
        .service
        .delete_session(&actor, session_id)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    upstream.abort();
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(runtime);
    std::fs::remove_dir_all(workspace).unwrap();
}

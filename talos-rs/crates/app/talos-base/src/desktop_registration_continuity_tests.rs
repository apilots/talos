use super::*;

#[tokio::test]
async fn deleted_desktop_registration_preserves_local_identity_and_explicitly_enrolls_new_uuid() {
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = fixture.host("Disposable laptop");
    let old = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&old).await;
    let proof = fixture.home.path().join("keep-workspace.txt");
    std::fs::write(&proof, "retained").unwrap();
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &Actor::regular("user-1").with_access_token("user-1"),
            talos_types::DeleteComputerRequest {
                node_id: old.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        YamlConfigStore::new(fixture.config.source_path())
            .removed_registration_owner()
            .unwrap()
            .as_deref(),
        Some("user-1")
    );
    assert_eq!(
        fixture.runtime.host.local_computer_id().await.unwrap(),
        talos_types::LOCAL_COMPUTER_ID
    );
    assert!(!host.execution_host.is_finished());
    let new = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(new, old);
    fixture.registered(&new).await;
    assert!(fixture
        .runtime
        .host
        .stores
        .storage
        .query("SELECT node_id FROM agent_nodes WHERE node_id = ?", &[&old])
        .await
        .unwrap()
        .is_empty());
    assert_eq!(std::fs::read_to_string(proof).unwrap(), "retained");
    assert_eq!(
        fixture
            .connections
            .directory()
            .get_computer(&talos_auth::Actor::regular("user-1"), &old)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::ResourceNotFound
    );
    assert!(!host.execution_host.is_finished());
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown_host().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn retained_metadata_and_identity_do_not_wait_for_registration_retirement() {
    use talos_app_protocol::{
        requests::{ClientRequest, ClientRequestParams},
        ClientMethod,
    };
    use talos_app_server::AppServerApplication;
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = fixture.host("Local metadata");
    let registered = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    let retirement = fixture.runtime.host.registration_retirement.lock().await;
    YamlConfigStore::new(fixture.config.source_path())
        .mark_registration_removed(&registered, "user-1")
        .unwrap();
    let actor = Actor::regular("user-1").with_access_token("user-1");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        let identity = host
            .dispatch(
                &actor,
                ClientRequest {
                    computer_id: None,
                    method: ClientMethod::DesktopComputerIdentity,
                    params: ClientRequestParams::DesktopComputerIdentity(Default::default()),
                },
            )
            .await
            .unwrap();
        assert_eq!(identity.body["nodeId"], talos_types::LOCAL_COMPUTER_ID);
        assert_eq!(
            fixture
                .runtime
                .host
                .local_computer_for_client(&actor)
                .await
                .unwrap(),
            Some(talos_types::LOCAL_COMPUTER_ID.into())
        );
        fixture
            .runtime
            .service
            .list_sessions(
                &actor,
                talos_types::SessionListRequest {
                    provider_kind: None,
                    bound_agent_id: None,
                    node_id: Some(talos_types::LOCAL_COMPUTER_ID.into()),
                    limit: None,
                    offset: None,
                    project_id: None,
                },
            )
            .await
            .unwrap();
        fixture
            .runtime
            .service
            .list_projects(
                &actor,
                talos_types::ProjectListRequest {
                    node_id: Some(talos_types::LOCAL_COMPUTER_ID.into()),
                },
            )
            .await
            .unwrap();
        fixture
            .runtime
            .service
            .local_computer(&actor)
            .await
            .unwrap();
    })
    .await
    .expect("retained reads must not await registration cleanup");
    drop(retirement);
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn signed_in_desktop_routes_local_and_remote_agent_management_through_computer_scope() {
    use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = Arc::new(fixture.host("Desktop"));
    let local_identity = host.enroll_computer(None, None).await.unwrap();
    let local_node_id = local_identity.node_id.clone().unwrap();
    fixture.registered(&local_node_id).await;

    // Stand up a second remote Computer owned by user-1 on the same ConnectionsServer.
    let remote_home = tempfile::Builder::new()
        .prefix(".talos-remote-agent-test-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let remote_paths = TalosPaths::from_home(remote_home.path().to_path_buf());
    remote_paths.ensure_base_dirs().unwrap();
    let mut remote_config = Config::default().with_runtime_paths(remote_paths);
    remote_config.apply_derived_paths();
    remote_config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: remote_config.llm.model.clone(),
        context_window: 32768,
        ..talos_config::ProviderModelConfig::new(remote_config.llm.model.clone())
    }];
    remote_config.cloud = fixture.config.cloud.clone();
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let directory = fixture.connections.directory().clone();
    let created = directory
        .create_computer(
            &actor,
            talos_types::CreateNodeRequest {
                display_name: "Remote Computer".into(),
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let credential = talos_types::ConnectionAuth {
        node_id: created.credential.node_id,
        token: created.credential.token,
    };
    let registration = directory
        .register(
            &credential,
            talos_types::ConnectionRegisterRequest { system_info: None },
        )
        .await
        .unwrap();
    let remote_cred_file = remote_home.path().join("remote-credential");
    std::fs::write(&remote_cred_file, &credential.token).unwrap();
    remote_config.agent_node.runner = Some(talos_config::AgentNodeRunnerConfig {
        transport: None,
        node_id: credential.node_id.clone(),
        connections_endpoint: fixture.config.cloud.agent_base_url.clone(),
        credential_file: remote_cred_file,
        trusted_ca_file: fixture.config.cloud.agent_trusted_ca_file.clone(),
    });
    persist_desktop_config(&remote_config);
    let mut remote_runtime = crate::build_application_runtime_with_migration_dir(
        remote_config.clone(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    remote_runtime.auth_service = Arc::new(TestAuth);
    *remote_runtime.host.local_owner.write().unwrap() = Some(actor.user_id.clone());
    let (_lease_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: talos_types::ConnectionAuth {
            node_id: credential.node_id.clone(),
            token: registration.lease_token,
        },
        owner_user_id: actor.user_id.clone(),
        lease_expires_at: registration.lease_expires_at,
    }));
    let remote_http = talos_gateway_http::HttpServer::new(
        remote_runtime.service.clone(),
        remote_runtime.event_service.clone(),
        Arc::new(TestAuth),
        remote_config,
        "127.0.0.1",
        0,
    )
    .with_auth_disabled(false)
    .router();
    let remote_stop = CancellationToken::new();
    let remote_relay = crate::relay_host::spawn_with_media(
        fixture.config.cloud.agent_base_url.clone(),
        RelayTlsTrust::default(),
        leases,
        remote_http,
        None,
        remote_stop.clone(),
    );
    fixture.registered(&credential.node_id).await;

    for (target_node, agent_id, agent_name) in [
        (local_node_id.as_str(), "local-bot", "Local Bot"),
        (credential.node_id.as_str(), "remote-bot", "Remote Bot"),
    ] {
        let providers_resp = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match host
                    .dispatch(
                        &actor,
                        ClientRequest::decode(
                            "agentProvider/list",
                            Some(serde_json::json!({"nodeId": target_node})),
                        )
                        .unwrap(),
                    )
                    .await
                {
                    Ok(resp) => break resp,
                    Err(err) if err.code == ErrorCode::ServiceUnavailable => {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(err) => panic!("agentProvider/list on {target_node} failed: {err:?}"),
                }
            }
        })
        .await
        .unwrap();
        let providers: talos_types::AgentProviderListResponse =
            serde_json::from_value(providers_resp.body).unwrap();
        assert!(providers
            .data
            .iter()
            .any(|p| p.provider_kind == talos_types::AgentProviderKind::Kernel && p.available));

        let created_resp = host
            .dispatch(
                &actor,
                ClientRequest::decode(
                    "agent/create",
                    Some(serde_json::json!({
                        "agentRef": {"nodeId": target_node, "agentId": agent_id},
                        "name": agent_name,
                        "enabled": true,
                        "description": "",
                        "providerKind": "kernel",
                        "avatar": {"type": "preset", "shape": "orbit", "color": "blue"}
                    })),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let created_agent: talos_types::AgentInfo =
            serde_json::from_value(created_resp.body).unwrap();
        assert_eq!(created_agent.summary.agent_ref.node_id, target_node);
        assert_eq!(created_agent.summary.agent_ref.agent_id, agent_id);

        let list_resp = host
            .dispatch(
                &actor,
                ClientRequest::decode(
                    "agent/list",
                    Some(serde_json::json!({"nodeId": target_node})),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let listed: talos_types::AgentListResponse =
            serde_json::from_value(list_resp.body).unwrap();
        assert!(listed
            .data
            .iter()
            .any(|a| a.agent_ref.node_id == target_node && a.agent_ref.agent_id == agent_id));
        assert!(listed
            .data
            .iter()
            .all(|a| a.agent_ref.node_id == target_node));
    }

    remote_stop.cancel();
    let _ = remote_relay.await;
    remote_runtime.shutdown().await.unwrap();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn registration_removal_and_reregistration_preserve_sessions_projects_and_agents() {
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(request): axum::Json<serde_json::Value>| async move {
            use axum::response::IntoResponse;
            if request["stream"] != true {
                return axum::Json(serde_json::json!({
                    "id":"title", "model":"review",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"Session title"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}
                }))
                .into_response();
            }
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Acknowledged.\"}}]}\n\n",
                    "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                ),
            )
                .into_response()
        }),
    );
    let upstream = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let llm: talos_config::LlmConfig = serde_json::from_value(serde_json::json!({
        "provider": "local-test",
        "model": "review",
        "custom_providers": {
            "local-test": {
                "name": "Local test",
                "protocol": "chat",
                "base_url": endpoint,
                "models": [{"id": "review"}]
            }
        }
    }))
    .unwrap();

    let fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let host = Arc::new(fixture.host("Desktop"));

    // 1. Register as old_uuid and create Project + Agent + Session + initial Turn.
    let old_uuid = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&old_uuid).await;

    let project_dir = fixture.home.path().join("persistent-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_resp = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "project/create",
                Some(serde_json::json!({
                    "nodeId": old_uuid,
                    "name": "Persistent Project",
                    "directory": project_dir,
                })),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let project = serde_json::from_value::<talos_types::ProjectCreateResponse>(project_resp.body)
        .unwrap()
        .project;
    assert_eq!(project.node_id, old_uuid);

    let agent_resp = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "agent/create",
                Some(serde_json::json!({
                    "agentRef": {"nodeId": old_uuid, "agentId": "persistent-bot"},
                    "name": "Persistent Bot v1",
                    "enabled": true,
                    "description": "Created before unregistration",
                    "providerKind": "kernel",
                    "avatar": {"type": "preset", "shape": "orbit", "color": "blue"}
                })),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let agent: talos_types::AgentInfo = serde_json::from_value(agent_resp.body).unwrap();
    assert_eq!(agent.summary.agent_ref.node_id, old_uuid);

    let session_id = "persistent-session-1";
    host.start_turn(
        &actor,
        talos_types::talos::SessionSource::http(),
        talos_types::StartTurnRequest {
            provider_kind: Some(talos_types::AgentProviderKind::Kernel),
            git_placement: None,
            node_id: Some(old_uuid.clone()),
            session_id: session_id.into(),
            input: talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "Turn one before unregister".into(),
                }],
            },
            model_selection: None,
            user_permission_mode: None,
            project_id: Some(project.project_id.clone()),
            current_directory: None,
            client_request_id: None,
        },
    )
    .await
    .unwrap();

    // Wait until Turn 1 settles in Session history.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let hist = host
                .dispatch(
                    &actor,
                    ClientRequest::decode(
                        "session/history",
                        Some(serde_json::json!({"sessionId": session_id})),
                    )
                    .unwrap(),
                )
                .await
                .unwrap();
            if hist.body["data"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("turn 1 should settle in history");

    // 2. Delete / revoke the Computer registration.
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &actor,
            talos_types::DeleteComputerRequest {
                node_id: old_uuid.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.runtime.host.local_computer_id().await.unwrap(),
        talos_types::LOCAL_COMPUTER_ID
    );

    // 3. Re-register with a brand new Computer UUID.
    let new_uuid = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(new_uuid, old_uuid);
    fixture.registered(&new_uuid).await;

    // 4a. Old Session history can still be read (and projects the new local nodeId).
    let read_session = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "session/get",
                Some(serde_json::json!({"sessionId": session_id})),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_session.body["session"]["nodeId"], new_uuid);

    let history_before_turn2 = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "session/history",
                Some(serde_json::json!({"sessionId": session_id})),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let count_before_turn2 = history_before_turn2.body["data"].as_array().unwrap().len();
    assert!(count_before_turn2 >= 1);

    // 4b. A new Turn can still be sent on the old Session under the new Computer UUID.
    host.start_turn(
        &actor,
        talos_types::talos::SessionSource::http(),
        talos_types::StartTurnRequest {
            provider_kind: Some(talos_types::AgentProviderKind::Kernel),
            git_placement: None,
            node_id: Some(new_uuid.clone()),
            session_id: session_id.into(),
            input: talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "Turn two after reregister".into(),
                }],
            },
            model_selection: None,
            user_permission_mode: None,
            project_id: None,
            current_directory: None,
            client_request_id: None,
        },
    )
    .await
    .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let hist = host
                .dispatch(
                    &actor,
                    ClientRequest::decode(
                        "session/history",
                        Some(serde_json::json!({"sessionId": session_id})),
                    )
                    .unwrap(),
                )
                .await
                .unwrap();
            if hist.body["data"]
                .as_array()
                .is_some_and(|rows| rows.len() > count_before_turn2)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("turn 2 on old session should settle after re-registration");

    // 4c. Old Project can still be opened/read and retains its Session count.
    let opened_project_resp = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "project/read",
                Some(serde_json::json!({"project_id": project.project_id})),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let opened_project =
        serde_json::from_value::<talos_types::ProjectReadResponse>(opened_project_resp.body)
            .unwrap()
            .project;
    assert_eq!(opened_project.node_id, new_uuid);
    assert_eq!(opened_project.name, "Persistent Project");
    assert_eq!(opened_project.session_count, 1);

    // 4d. Old Agent can still be read and updated under the new Computer UUID.
    let read_agent_resp = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "agent/read",
                Some(serde_json::json!({
                    "agentRef": {"nodeId": new_uuid, "agentId": "persistent-bot"}
                })),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let read_agent: talos_types::AgentInfo = serde_json::from_value(read_agent_resp.body).unwrap();
    assert_eq!(read_agent.summary.name, "Persistent Bot v1");

    let updated_agent_resp = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "agent/update",
                Some(serde_json::json!({
                    "agentRef": {"nodeId": new_uuid, "agentId": "persistent-bot"},
                    "expectedDefinitionRevision": read_agent.definition.definition_revision,
                    "expectedMetadataRevision": read_agent.summary.metadata.as_ref().map(|m| m.metadata_revision),
                    "name": "Persistent Bot v2",
                    "enabled": true,
                    "description": "Updated after reregistration",
                    "avatar": {"type": "preset", "shape": "clover", "color": "ink"}
                })),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let updated_agent: talos_types::AgentInfo =
        serde_json::from_value(updated_agent_resp.body).unwrap();
    assert_eq!(updated_agent.summary.agent_ref.node_id, new_uuid);
    assert_eq!(updated_agent.summary.name, "Persistent Bot v2");

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

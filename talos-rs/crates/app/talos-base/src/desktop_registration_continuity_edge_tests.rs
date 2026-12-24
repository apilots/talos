//! Extended S05 desktop registration continuity edge-case tests:
//! repeated removal, process restart, interrupted removal, stale leases,
//! cross-account isolation, and owner-readable workspace files.
use super::*;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use talos_app_protocol::requests::ClientRequest;
use talos_app_server::AppServerApplication;

async fn spawn_mock_llm() -> (talos_config::LlmConfig, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(request): axum::Json<serde_json::Value>| async move {
            use axum::response::IntoResponse;
            if request["stream"] != true {
                return axum::Json(serde_json::json!({
                    "id":"title", "model":"review",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"Continuity session"},"finish_reason":"stop"}],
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
    let handle = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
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
    (llm, handle)
}

async fn restart_runtime(fixture: &mut DesktopFixture) {
    fixture.runtime.shutdown().await.unwrap();
    fixture.runtime.shutdown_host().await.unwrap();
    fixture.config = fixture.config.reload().unwrap();
    let mut rebuilt = crate::build_application_runtime_with_migration_dir(
        fixture.config.clone(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    rebuilt.auth_service = Arc::new(TestAuth);
    rebuilt
        .service
        .account
        .set_cloud_session_cache(CloudSessionCache::for_talos_home(fixture.home.path()))
        .unwrap();
    fixture.runtime = rebuilt;
}

async fn create_project_and_session(
    host: &DesktopApplication,
    actor: &Actor,
    node_id: &str,
    project_name: &str,
    project_dir: &Path,
    session_id: &str,
    prompt: &str,
) -> talos_types::ProjectInfo {
    std::fs::create_dir_all(project_dir).unwrap();
    let project_resp = host
        .dispatch(
            actor,
            ClientRequest::decode(
                "project/create",
                Some(serde_json::json!({
                    "nodeId": node_id,
                    "name": project_name,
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
    host.start_turn(
        actor,
        talos_types::talos::SessionSource::http(),
        talos_types::StartTurnRequest {
            provider_kind: Some(talos_types::AgentProviderKind::Kernel),
            git_placement: None,
            node_id: Some(node_id.into()),
            session_id: session_id.into(),
            input: talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: prompt.into(),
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
    wait_for_session_history_len(host, actor, session_id, 1).await;
    project
}

async fn wait_for_session_history_len(
    host: &DesktopApplication,
    actor: &Actor,
    session_id: &str,
    min_len: usize,
) -> usize {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let hist = host
                .dispatch(
                    actor,
                    ClientRequest::decode(
                        "session/history",
                        Some(serde_json::json!({"sessionId": session_id})),
                    )
                    .unwrap(),
                )
                .await
                .unwrap();
            if let Some(rows) = hist.body["data"].as_array() {
                if rows.len() >= min_len {
                    return rows.len();
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("session history should reach expected length")
}

async fn read_workspace_file_via_preview(
    host: &DesktopApplication,
    actor: &Actor,
    session_id: &str,
    path: &str,
) -> TalosResult<String> {
    let prepare_resp = host
        .dispatch(
            actor,
            ClientRequest::decode(
                "file/preview/prepare",
                Some(serde_json::json!({
                    "source": {
                        "kind": "sessionPath",
                        "sessionId": session_id,
                        "path": path
                    }
                })),
            )
            .unwrap(),
        )
        .await?;
    let descriptor: talos_types::FilePreviewDescriptor =
        serde_json::from_value(prepare_resp.body).unwrap();
    let read_resp = host
        .dispatch(
            actor,
            ClientRequest::decode(
                "file/preview/read",
                Some(serde_json::json!({
                    "previewId": descriptor.preview_id,
                    "resourcePath": descriptor.entry_path,
                    "offset": 0,
                    "limit": 65536
                })),
            )
            .unwrap(),
        )
        .await?;
    let content: talos_types::FilePreviewContent = serde_json::from_value(read_resp.body).unwrap();
    let bytes = BASE64.decode(content.data_base64).unwrap();
    Ok(String::from_utf8(bytes).unwrap())
}

#[tokio::test]
async fn repeated_registration_removal_and_reenrollment_preserves_business_continuity() {
    let (llm, upstream) = spawn_mock_llm().await;
    let fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let host = Arc::new(fixture.host("Desktop"));

    let uuid_1 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&uuid_1).await;

    let project_dir = fixture.home.path().join("repeated-removal-project");
    let project = create_project_and_session(
        &host,
        &actor,
        &uuid_1,
        "Repeated Project",
        &project_dir,
        "repeated-session",
        "Initial turn",
    )
    .await;
    let workspace_file = project_dir.join("notes.md");
    std::fs::write(&workspace_file, "durable workspace note").unwrap();

    // Remove -> re-enroll #2 -> remove -> re-enroll #3.
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &actor,
            talos_types::DeleteComputerRequest {
                node_id: uuid_1.clone(),
            },
        )
        .await
        .unwrap();
    let uuid_2 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(uuid_2, uuid_1);
    fixture.registered(&uuid_2).await;

    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &actor,
            talos_types::DeleteComputerRequest {
                node_id: uuid_2.clone(),
            },
        )
        .await
        .unwrap();
    let uuid_3 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(uuid_3, uuid_1);
    assert_ne!(uuid_3, uuid_2);
    fixture.registered(&uuid_3).await;

    let session_get = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "session/get",
                Some(serde_json::json!({"sessionId": "repeated-session"})),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(session_get.body["session"]["nodeId"], uuid_3);

    let project_read = host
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
    let project_info =
        serde_json::from_value::<talos_types::ProjectReadResponse>(project_read.body)
            .unwrap()
            .project;
    assert_eq!(project_info.node_id, uuid_3);
    assert_eq!(project_info.session_count, 1);

    assert_eq!(
        read_workspace_file_via_preview(&host, &actor, "repeated-session", "notes.md")
            .await
            .unwrap(),
        "durable workspace note"
    );

    let count_before = wait_for_session_history_len(&host, &actor, "repeated-session", 1).await;
    host.start_turn(
        &actor,
        talos_types::talos::SessionSource::http(),
        talos_types::StartTurnRequest {
            provider_kind: Some(talos_types::AgentProviderKind::Kernel),
            git_placement: None,
            node_id: Some(uuid_3),
            session_id: "repeated-session".into(),
            input: talos_types::AgentUserInput {
                content: vec![talos_types::AgentUserContent::Text {
                    text: "Third registration turn".into(),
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
    wait_for_session_history_len(&host, &actor, "repeated-session", count_before + 1).await;

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn process_restart_after_removal_and_reenrollment_preserves_data_and_identity() {
    let (llm, upstream) = spawn_mock_llm().await;
    let mut fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");

    let uuid_1 = {
        let host = fixture.host("Desktop");
        let uuid_1 = host
            .enroll_computer(None, None)
            .await
            .unwrap()
            .node_id
            .unwrap();
        fixture.registered(&uuid_1).await;
        let project_dir = fixture.home.path().join("restart-project");
        create_project_and_session(
            &host,
            &actor,
            &uuid_1,
            "Restart Project",
            &project_dir,
            "restart-session",
            "Before removal",
        )
        .await;
        std::fs::write(project_dir.join("persisted.txt"), "across-restart").unwrap();
        fixture
            .runtime
            .service
            .nodes
            .delete_computer(
                &actor,
                talos_types::DeleteComputerRequest {
                    node_id: uuid_1.clone(),
                },
            )
            .await
            .unwrap();
        host.stop_registration().await.unwrap();
        uuid_1
    };

    // Process restart #1 while registration is removed.
    restart_runtime(&mut fixture).await;
    let uuid_2 = {
        // Use a distinct device name because remote Connections still holds uuid_1 under "Desktop"
        // when local removal was interrupted before remote delete ran.
        let host = fixture.host("Desktop Recovered");
        assert_eq!(
            fixture.runtime.host.local_computer_id().await.unwrap(),
            talos_types::LOCAL_COMPUTER_ID
        );
        let unregistered_session = host
            .dispatch(
                &actor,
                ClientRequest::decode(
                    "session/get",
                    Some(serde_json::json!({"sessionId": "restart-session"})),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            unregistered_session.body["session"]["nodeId"],
            talos_types::LOCAL_COMPUTER_ID
        );
        assert_eq!(
            read_workspace_file_via_preview(&host, &actor, "restart-session", "persisted.txt")
                .await
                .unwrap(),
            "across-restart"
        );

        let uuid_2 = host
            .enroll_computer(None, None)
            .await
            .unwrap()
            .node_id
            .unwrap();
        assert_ne!(uuid_2, uuid_1);
        fixture.registered(&uuid_2).await;
        host.stop_registration().await.unwrap();
        uuid_2
    };

    // Process restart #2 after re-enrollment.
    restart_runtime(&mut fixture).await;
    let host = fixture.host("Desktop Mode B");
    let resumed = host.enroll_computer(None, None).await.unwrap();
    assert_eq!(resumed.node_id.as_deref(), Some(uuid_2.as_str()));
    fixture.registered(&uuid_2).await;
    let after_restart_session = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "session/get",
                Some(serde_json::json!({"sessionId": "restart-session"})),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_restart_session.body["session"]["nodeId"], uuid_2);
    assert_eq!(
        read_workspace_file_via_preview(&host, &actor, "restart-session", "persisted.txt")
            .await
            .unwrap(),
        "across-restart"
    );

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn interrupted_removal_recovers_cleanly_on_restart_with_business_data_intact() {
    let (llm, upstream) = spawn_mock_llm().await;
    let mut fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");

    // Mode A: Local registration marked removed while remote delete did not run.
    let uuid_1 = {
        let host = fixture.host("Desktop");
        let uuid_1 = host
            .enroll_computer(None, None)
            .await
            .unwrap()
            .node_id
            .unwrap();
        fixture.registered(&uuid_1).await;
        let project_dir = fixture.home.path().join("interrupted-project");
        create_project_and_session(
            &host,
            &actor,
            &uuid_1,
            "Interrupted Project",
            &project_dir,
            "interrupted-session",
            "Before interrupted removal",
        )
        .await;
        std::fs::write(project_dir.join("safe.txt"), "safe-across-crash").unwrap();

        YamlConfigStore::new(fixture.config.source_path())
            .mark_registration_removed(&uuid_1, "user-1")
            .unwrap();
        // Drop host without graceful stop_registration() to simulate process interruption.
        uuid_1
    };

    restart_runtime(&mut fixture).await;
    let uuid_2 = {
        // Use a distinct device name because remote Connections still holds uuid_1 under "Desktop"
        // when local removal was interrupted before remote delete ran.
        let host = fixture.host("Desktop Recovered");
        assert_eq!(
            fixture.runtime.host.local_computer_id().await.unwrap(),
            talos_types::LOCAL_COMPUTER_ID
        );
        assert_eq!(
            read_workspace_file_via_preview(&host, &actor, "interrupted-session", "safe.txt")
                .await
                .unwrap(),
            "safe-across-crash"
        );
        let uuid_2 = host
            .enroll_computer(None, None)
            .await
            .unwrap()
            .node_id
            .unwrap();
        assert_ne!(uuid_2, uuid_1);
        fixture.registered(&uuid_2).await;

        // Mode B: Remote Connections deleted the Computer before local observation ran.
        fixture
            .connections
            .directory()
            .delete_computer(&talos_auth::Actor::regular("user-1"), &uuid_2)
            .await
            .unwrap();
        uuid_2
    };

    restart_runtime(&mut fixture).await;
    let host = fixture.host("Desktop Mode B");
    let uuid_3 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(uuid_3, uuid_2);
    fixture.registered(&uuid_3).await;
    assert_eq!(
        read_workspace_file_via_preview(&host, &actor, "interrupted-session", "safe.txt")
            .await
            .unwrap(),
        "safe-across-crash"
    );

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn stale_leases_and_revoked_credentials_are_rejected_while_current_enrollment_works() {
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let host = fixture.host("Desktop");

    let uuid_1 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&uuid_1).await;
    let runner_1 = YamlConfigStore::new(fixture.config.source_path())
        .load_agent_node()
        .unwrap()
        .runner
        .unwrap();
    let old_credential = talos_types::ConnectionAuth {
        node_id: runner_1.node_id.clone(),
        token: std::fs::read_to_string(&runner_1.credential_file)
            .unwrap()
            .trim()
            .to_owned(),
    };
    let connections_client =
        crate::application_computer_identity::runner_connections_client(&fixture.config, &runner_1)
            .unwrap();
    let old_lease = connections_client
        .register(
            &old_credential,
            talos_types::ConnectionRegisterRequest { system_info: None },
        )
        .await
        .unwrap();
    let old_lease_auth = talos_types::ConnectionAuth {
        node_id: uuid_1.clone(),
        token: old_lease.lease_token,
    };

    // Remove uuid_1 and enroll uuid_2.
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &actor,
            talos_types::DeleteComputerRequest {
                node_id: uuid_1.clone(),
            },
        )
        .await
        .unwrap();
    let uuid_2 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&uuid_2).await;

    // Revoked uuid_1 lease & credential are rejected by Connections.
    assert!(connections_client
        .heartbeat(&old_lease_auth, talos_types::NodeHealth::Healthy)
        .await
        .is_err());
    assert!(connections_client
        .register(
            &old_credential,
            talos_types::ConnectionRegisterRequest { system_info: None },
        )
        .await
        .is_err());

    // Capture a lease on uuid_2, then supersede it by re-enrolling/rotating credential.
    let runner_2 = YamlConfigStore::new(fixture.config.source_path())
        .load_agent_node()
        .unwrap()
        .runner
        .unwrap();
    let cred_2 = talos_types::ConnectionAuth {
        node_id: uuid_2.clone(),
        token: std::fs::read_to_string(&runner_2.credential_file)
            .unwrap()
            .trim()
            .to_owned(),
    };
    let superseded_lease = connections_client
        .register(
            &cred_2,
            talos_types::ConnectionRegisterRequest { system_info: None },
        )
        .await
        .unwrap();
    let superseded_lease_auth = talos_types::ConnectionAuth {
        node_id: uuid_2.clone(),
        token: superseded_lease.lease_token,
    };
    host.stop_registration().await.unwrap();
    host.enroll_computer(Some(uuid_2.clone()), None)
        .await
        .unwrap();
    fixture.registered(&uuid_2).await;

    // Superseded lease on uuid_2 is rejected while uuid_2's active registration works.
    assert!(connections_client
        .heartbeat(&superseded_lease_auth, talos_types::NodeHealth::Healthy)
        .await
        .is_err());
    assert!(fixture.registered(&uuid_2).await.available);
    host.dispatch(
        &actor,
        ClientRequest::decode("session/list", Some(serde_json::json!({}))).unwrap(),
    )
    .await
    .unwrap();

    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn cross_account_isolation_blocks_other_user_reads_after_removal_and_reenrollment() {
    let (llm, upstream) = spawn_mock_llm().await;
    let fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let user_1 = Actor::regular("user-1").with_access_token("user-1");
    let user_2 = Actor::regular("user-2").with_access_token("user-2");
    let host = fixture.host("Desktop");

    let uuid_1 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&uuid_1).await;

    let project_dir = fixture.home.path().join("user1-private-project");
    let project = create_project_and_session(
        &host,
        &user_1,
        &uuid_1,
        "User 1 Private",
        &project_dir,
        "user1-session",
        "Private prompt",
    )
    .await;
    std::fs::write(project_dir.join("secret.txt"), "top-secret-user-1").unwrap();

    // Remove user-1's Computer registration and sign out.
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &user_1,
            talos_types::DeleteComputerRequest {
                node_id: uuid_1.clone(),
            },
        )
        .await
        .unwrap();
    host.dispatch(
        &Actor::regular("anonymous"),
        ClientRequest::decode("auth/session/clear", None).unwrap(),
    )
    .await
    .unwrap();

    // Sign in user-2 on the same home after user-1's removal.
    fixture.login("user-2");
    let cross_enroll_err = host.enroll_computer(None, None).await.unwrap_err();
    assert_eq!(cross_enroll_err.error_code(), ErrorCode::PermissionDenied);

    // Account B is blocked both at the Desktop host boundary (PermissionDenied) and at the
    // Service/Store ownership layer (empty lists / ResourceNotFound).
    for (method, params) in [
        ("session/list", serde_json::json!({})),
        (
            "session/get",
            serde_json::json!({"sessionId": "user1-session"}),
        ),
        (
            "session/history",
            serde_json::json!({"sessionId": "user1-session"}),
        ),
        ("project/list", serde_json::json!({})),
        (
            "project/read",
            serde_json::json!({"project_id": project.project_id}),
        ),
    ] {
        assert!(matches!(
            host.dispatch(&user_2, ClientRequest::decode(method, Some(params)).unwrap()).await,
            Err(error) if matches!(error.code, ErrorCode::PermissionDenied | ErrorCode::ResourceNotFound)
        ));
    }
    assert!(
        read_workspace_file_via_preview(&host, &user_2, "user1-session", "secret.txt")
            .await
            .is_err()
    );

    assert!(fixture
        .runtime
        .service
        .list_sessions(
            &user_2,
            talos_types::SessionListRequest {
                provider_kind: None,
                bound_agent_id: None,
                node_id: None,
                limit: None,
                offset: None,
                project_id: None,
            },
        )
        .await
        .unwrap()
        .sessions
        .is_empty());
    assert!(fixture
        .runtime
        .service
        .get_session(&user_2, "user1-session")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(fixture
        .runtime
        .service
        .list_projects(&user_2, talos_types::ProjectListRequest { node_id: None })
        .await
        .unwrap()
        .is_empty());
    assert!(fixture
        .runtime
        .service
        .get_project(&user_2, &project.project_id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(fixture
        .runtime
        .service
        .prepare_file_preview(
            &user_2,
            talos_types::FilePreviewPrepareRequest {
                source: talos_types::FilePreviewSource::SessionPath {
                    session_id: "user1-session".into(),
                    path: "secret.txt".into(),
                },
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));

    // Re-enroll under user-1 and verify user-2 remains isolated from user-1's resources.
    fixture.login("user-1");
    host.host.resume_login(&user_1);
    let uuid_2 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&uuid_2).await;

    assert!(fixture
        .runtime
        .service
        .get_session(&user_2, "user1-session")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(fixture
        .runtime
        .service
        .get_project(&user_2, &project.project_id)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(
        read_workspace_file_via_preview(&host, &user_2, "user1-session", "secret.txt")
            .await
            .is_err()
    );

    // Account A still reads its own Session, Project, and Workspace file cleanly.
    assert_eq!(
        read_workspace_file_via_preview(&host, &user_1, "user1-session", "secret.txt")
            .await
            .unwrap(),
        "top-secret-user-1"
    );

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn owner_workspace_files_remain_readable_after_removal_and_restart() {
    let (llm, upstream) = spawn_mock_llm().await;
    let mut fixture = DesktopFixture::with_llm(llm).await;
    fixture.login("user-1");
    let actor = Actor::regular("user-1").with_access_token("user-1");

    let (uuid_1, project_dir) = {
        let host = fixture.host("Desktop");
        let uuid_1 = host
            .enroll_computer(None, None)
            .await
            .unwrap()
            .node_id
            .unwrap();
        fixture.registered(&uuid_1).await;

        let project_dir = fixture.home.path().join("owner-workspace");
        create_project_and_session(
            &host,
            &actor,
            &uuid_1,
            "Owner Workspace",
            &project_dir,
            "workspace-session",
            "Create workspace session",
        )
        .await;
        std::fs::write(project_dir.join("readme.md"), "# Owner Workspace File\n").unwrap();
        assert_eq!(
            read_workspace_file_via_preview(&host, &actor, "workspace-session", "readme.md")
                .await
                .unwrap(),
            "# Owner Workspace File\n"
        );

        fixture
            .runtime
            .service
            .nodes
            .delete_computer(
                &actor,
                talos_types::DeleteComputerRequest {
                    node_id: uuid_1.clone(),
                },
            )
            .await
            .unwrap();
        host.stop_registration().await.unwrap();
        (uuid_1, project_dir)
    };

    restart_runtime(&mut fixture).await;
    let host = fixture.host("Desktop Mode B");
    let listing = host
        .dispatch(
            &actor,
            ClientRequest::decode(
                "fs/directory/read",
                Some(serde_json::json!({ "path": project_dir.parent().unwrap() })),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(listing.body["directory"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == "owner-workspace"));
    assert_eq!(
        read_workspace_file_via_preview(&host, &actor, "workspace-session", "readme.md")
            .await
            .unwrap(),
        "# Owner Workspace File\n"
    );

    // Re-enroll and verify owner can still read the Workspace file.
    let uuid_2 = host
        .enroll_computer(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(uuid_2, uuid_1);
    fixture.registered(&uuid_2).await;
    assert_eq!(
        read_workspace_file_via_preview(&host, &actor, "workspace-session", "readme.md")
            .await
            .unwrap(),
        "# Owner Workspace File\n"
    );

    upstream.abort();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

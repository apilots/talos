use super::*;
use talos_app_protocol::requests::{ClientMethod, ClientRequest};

// Run each writer against its own copy of the initial Session.
async fn session_change<T: serde::de::DeserializeOwned>(
    method: ClientMethod,
    verb: &str,
    suffix: &str,
    mut body: Value,
) -> [T; 2] {
    let request = Request::builder()
        .method(verb)
        .uri(format!("/v1/sessions/mock-session{suffix}"))
        .header("content-type", "application/json")
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap();
    async fn initial_state(compact: bool) -> Arc<HttpApiState> {
        if !compact {
            return test_state(false).await;
        }
        let mut fixture = running_agent_events("mock-session", "initial-turn").await;
        let last = fixture.events.last().unwrap();
        fixture.events.push(CanonicalAgentEvent {
            identity: last.identity.clone(),
            sequence: last.sequence + 1,
            occurred_at: 2,
            payload: CanonicalAgentEventPayload::TurnCompleted(
                talos_agent_api::AgentTurnCompleted {
                    stop_reason: talos_agent_api::AgentStopReason::EndTurn,
                },
            ),
        });
        build_test_state(TestStateConfig {
            execution_fixture: Some(fixture),
            ..Default::default()
        })
        .await
    }
    let compact = matches!(&method, ClientMethod::SessionCompact);
    let http = test_router(initial_state(compact).await)
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(http.status(), StatusCode::OK, "HTTP {method}");
    body["sessionId"] = "mock-session".into();
    let params = ClientRequest::decode(method.as_str(), Some(body))
        .unwrap()
        .params;
    let rpc = rpc_body(
        initial_state(compact).await.as_ref(),
        &talos_service::Actor::regular("static-token"),
        params,
    )
    .await;
    [
        response_success_json(http).await,
        serde_json::from_value(rpc).unwrap(),
    ]
}

fn canonical_memory(body: &str) -> String {
    let timezone = talos_config::parse_timezone("Asia/Shanghai").expect("timezone");
    let context = talos_memory::DreamMemoryDocumentContext::new(
        talos_memory::MemoryUserId::parse("static-token").expect("user id"),
        talos_memory::DreamMemoryDate::parse("2026-04-04").expect("date"),
        talos_memory::MemoryTimezone::new(timezone),
    );
    let mut document = talos_memory::DreamMemoryDocument::new(
        context,
        talos_memory::MemoryProducer::User("static-token".to_string()),
        1_775_268_000,
    )
    .expect("Dream Memory document");
    document
        .create_entry(
            talos_memory::DreamMemoryEntry::builder()
                .memory_id(
                    talos_memory::MemoryId::parse("mem_0123456789abcdef0123456789abcdef")
                        .expect("memory id"),
                )
                .title("Example")
                .body(body)
                .occurred_at(1_775_268_000)
                .kind(talos_types::MemoryKind::Fact)
                .importance(talos_types::MemoryImportance::Normal)
                .provenance(talos_memory::DreamMemoryProvenance::UserAuthored)
                .build()
                .expect("memory entry"),
        )
        .expect("create memory entry");
    document.render().expect("render Dream Memory")
}

#[tokio::test]
async fn test_health() {
    let state = test_state(false).await;
    let app = Router::new()
        .route("/health", get(health_handler))
        .with_state(state);
    let resp = get_response(app, "/health").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let payload: Value = response_json(resp).await;
    assert_eq!(payload["auth_enabled"], true);
    assert_eq!(payload["cloud_auth_url"], "http://127.0.0.1:3000");
}

#[tokio::test]
async fn test_health_reports_auth_disabled() {
    let state = test_state(true).await;
    let app = Router::new()
        .route("/health", get(health_handler))
        .with_state(state);
    let resp = get_response(app, "/health").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let payload: Value = response_json(resp).await;
    assert_eq!(payload["auth_enabled"], false);
}

#[tokio::test]
async fn test_models() {
    let state = test_state(false).await;
    let app = Router::new()
        .route("/v1/models", get(list_models_handler))
        .with_state(state.clone());

    let resp = get_response(app, "/v1/models").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let payload: Value = response_json(resp).await;
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"]["models"][0]["id"], "qwen-plus");
    assert_eq!(payload["data"]["models"][0]["provider"], "bailian");
    assert_eq!(payload["data"]["models"][0]["context_window"], 32_768);
    assert_eq!(payload["data"]["models"][0]["reasoning"], true);
    assert_eq!(
        payload["data"]["defaultModelSelection"],
        serde_json::json!({
            "modelRef": {"provider": "bailian", "id": "qwen-plus"},
            "reasoningEffort": "medium"
        })
    );
    let rpc = rpc_body(
        &state,
        &talos_service::Actor::regular("static-token"),
        rpc_test_params!(list_models, Default::default()),
    )
    .await;
    assert_eq!(rpc, payload["data"]);
}

#[tokio::test]
async fn test_get_and_put_web_search_config_handlers() {
    let state = test_state(false).await;
    let web_search = talos_config::WebSearchToolConfig {
        provider: talos_config::WebSearchProviderConfig::Brave,
        brave: talos_config::WebSearchProviderRuntimeConfig {
            base_url: Some("https://brave.example/search".to_string()),
            timeout_ms: 12_000,
            ..Default::default()
        },
        ..Default::default()
    };

    let update_response = put_config_handler(
        State(state.clone()),
        Some(axum::extract::Extension(admin_auth())),
        super::super::request_scope::ProductQuery(talos_types::WorkspaceInfoRequest::default()),
        Json(talos_types::ConfigValue::WebSearch(Box::new(
            web_search.clone(),
        ))),
    )
    .await
    .expect("web search config update should succeed");
    let update_data = expect_success(update_response.0);
    assert_eq!(
        update_data,
        talos_types::ConfigResponse::WebSearch {
            config: Box::new(web_search.clone())
        }
    );

    let get_response = get_config_handler(
        State(state),
        Some(axum::extract::Extension(admin_auth())),
        super::super::request_scope::ProductQuery(talos_types::WorkspaceInfoRequest::default()),
        Path("webSearch".to_string()),
    )
    .await
    .expect("web search config read should succeed");
    let get_data = expect_success(get_response.0);

    assert_eq!(
        get_data,
        talos_types::ConfigResponse::WebSearch {
            config: Box::new(web_search)
        }
    );
}

#[tokio::test]
async fn test_config_handler_allows_authorized_regular_user() {
    let config = test_config();
    let state = test_state_with_config(config, false).await;
    let response = put_config_handler(
        State(state),
        Some(axum::extract::Extension(test_auth())),
        super::super::request_scope::ProductQuery(talos_types::WorkspaceInfoRequest::default()),
        Json(talos_types::ConfigValue::WebSearch(Box::default())),
    )
    .await
    .expect("authorized users can configure their environment");
    assert_eq!(
        expect_success(response.0),
        talos_types::ConfigResponse::WebSearch {
            config: Box::default()
        }
    );
}

fn admin_auth() -> RequestIdentity {
    RequestIdentity {
        role: talos_auth::UserRole::Admin,
        user_type: Default::default(),
        ..test_auth()
    }
}

#[tokio::test]
async fn test_profile_handler_returns_shared_profile_response() {
    let data: talos_types::ProfileReadResponse = shared_get(
        &test_state(false).await,
        "/v1/profile",
        rpc_test_params!(read_profile, talos_types::ProfileReadRequest::default()),
    )
    .await;
    assert_eq!(data.session_count, 1);
    assert_eq!(data.message_count, 1);
    assert_eq!(data.project_count, 0);
    assert!(!data.usage_available);
}

#[tokio::test]
async fn test_list_sessions_handler_returns_data_array() {
    let data: talos_types::SessionListResponse = shared_get(
        &test_state(false).await,
        "/v1/sessions",
        rpc_test_params!(list_sessions, SessionListRequest::default()),
    )
    .await;
    assert_eq!(data.sessions.len(), 1);
    assert_eq!(data.sessions[0].session.id, "mock-session");
    assert!(!data.sessions[0].has_active_turn);
}

#[tokio::test]
async fn test_get_session_handler_returns_not_found_for_unknown_session() {
    let state = test_state(false).await;
    let expected = state
        .gateway
        .get_session(
            &crate::server::access::shared_actor(&test_auth()),
            talos_types::SessionGetRequest {
                passive: false,
                session_id: "unknown-session".to_string(),
            },
        )
        .await
        .expect_err("unknown session should fail in the service")
        .to_api_error();

    let response = get_response(test_router(state), "/v1/sessions/unknown-session").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), 16_384)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        serde_json::to_value(talos_types::ApiResponse::<()>::error(expected)).unwrap()
    );
}

#[tokio::test]
async fn test_get_session_handler_returns_session_usage() {
    let state = test_state(false).await;
    let request = talos_types::SessionGetRequest {
        passive: false,
        session_id: "mock-session".into(),
    };
    let data: talos_types::SessionGetResponse = shared_get(
        &state,
        "/v1/sessions/mock-session",
        rpc_test_params!(get_session, request),
    )
    .await;
    assert_eq!(
        data.session.provider_kind,
        talos_types::AgentProviderKind::Kernel
    );
    assert_eq!(data.session.bound_agent_id, None);
    assert_eq!(data.session.usage.tokens.total_tokens, 120);
    assert_eq!(
        data.session
            .usage
            .context
            .map(|context| context.used_tokens),
        Some(80)
    );
}

#[tokio::test]
async fn test_patch_session_handler_returns_success_ack() {
    for data in session_change::<talos_types::SessionUpdateResponse>(
        ClientMethod::SessionPatch,
        "PATCH",
        "",
        serde_json::json!({
            "conf": {
                "modelSelection": {
                    "modelRef": { "provider": "bailian", "id": "qwen-plus" },
                    "reasoningEffort": "medium"
                }
            }
        }),
    )
    .await
    {
        assert_eq!(data.session.id, "mock-session");
    }
}

#[tokio::test]
async fn test_close_session_handler_returns_success() {
    for data in session_change::<talos_types::SessionCloseResponse>(
        ClientMethod::SessionClose,
        "POST",
        "/close",
        Value::Null,
    )
    .await
    {
        assert!(data.success);
    }
}

#[tokio::test]
async fn test_delete_session_handler_returns_success() {
    for data in session_change::<talos_types::SessionDeleteResponse>(
        ClientMethod::SessionDelete,
        "DELETE",
        "",
        Value::Null,
    )
    .await
    {
        assert!(data.success);
    }
}

#[tokio::test]
async fn test_compact_session_handler_returns_session_payload() {
    for data in session_change::<talos_types::SessionCompactResponse>(
        ClientMethod::SessionCompact,
        "POST",
        "/compact",
        Value::Null,
    )
    .await
    {
        assert_eq!(data.session.id, "mock-session");
        // The existing execution turn remains visible after compaction.
        assert_eq!(data.session.message_count, 2);
    }
}

#[tokio::test]
async fn test_compact_session_handler_maps_active_turn_to_conflict() {
    let execution_fixture = running_agent_events("mock-session", "turn-running").await;
    let state = build_test_state(TestStateConfig {
        execution_fixture: Some(execution_fixture),
        ..Default::default()
    })
    .await;

    let error =
        compact_session_handler(State(state), test_actor(), Path("mock-session".to_string()))
            .await
            .expect_err("active session compaction should be rejected");

    assert_eq!(error.into_response().status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_clear_session_handler_returns_reset_session_payload() {
    for data in session_change::<talos_types::SessionClearResponse>(
        ClientMethod::SessionClear,
        "POST",
        "/clear",
        Value::Null,
    )
    .await
    {
        assert_eq!(data.session.id, "mock-session");
        assert_eq!(data.session.message_count, 0);
        assert_eq!(data.session.usage.tokens.total_tokens, 0);
    }
}

#[tokio::test]
async fn test_get_workspace_doc_handler_returns_exists_false_for_missing_file() {
    let (config, workspace_dir) = isolated_test_config();
    let state = test_state_with_config(config, false).await;

    let data: talos_types::WorkspaceDocReadResponse = shared_get(
        &state,
        "/v1/workspace/docs/identity",
        rpc_test_params!(
            read_workspace_doc,
            talos_types::WorkspaceDocReadRequest {
                node_id: None,
                agent_id: None,
                kind: talos_types::WorkspaceDocKind::Identity,
            }
        ),
    )
    .await;
    assert_eq!(data.doc.kind, talos_types::WorkspaceDocKind::Identity);
    assert!(!data.doc.exists);
    assert_eq!(data.doc.content, "");
    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn test_put_and_get_memory_file_handlers_roundtrip() {
    let (config, workspace_dir) = isolated_test_config();
    let state = test_state_with_config(config, false).await;

    let put_response = put_memory_file_handler(
        State(state.clone()),
        test_actor(),
        Path("2026-04-04".to_string()),
        super::super::request_scope::ProductJson(talos_types::MemoryFileWriteRequest {
            node_id: None,
            date: "2026-04-04".to_string(),
            content: canonical_memory("stable fact"),
            expected_version: None,
        }),
    )
    .await
    .expect("put memory file should succeed");

    let put_data = expect_success(put_response.0);
    assert_eq!(put_data.file.date, "2026-04-04");

    let get_data: talos_types::MemoryFileReadResponse = shared_get(
        &state,
        "/v1/memory/files/2026-04-04",
        rpc_test_params!(
            read_memory_file,
            talos_types::MemoryFileReadRequest {
                node_id: None,
                date: put_data.file.date,
            }
        ),
    )
    .await;
    assert!(get_data.file.content.contains("stable fact"));
    let list_data: talos_types::MemoryFileListResponse = shared_get(
        &state,
        "/v1/memory/files?limit=10",
        rpc_test_params!(
            list_memory_files,
            talos_types::MemoryFileListRequest {
                limit: Some(10),
                ..Default::default()
            }
        ),
    )
    .await;
    assert_eq!(list_data.data[0].date, "2026-04-04");
    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn test_http_and_app_server_adapters_share_service_contract() {
    use super::super::request_scope::ProductQuery;
    use talos_app_protocol::errors::INVALID_PARAMS;

    let (config, workspace_dir) = isolated_test_config();
    let state = test_state_with_config(config, false).await;
    let admin = RequestIdentity {
        user_id: "admin-token".into(),
        ..admin_auth()
    };
    let http = get_llm_handler(
        State(state.clone()),
        Some(axum::Extension(admin.clone())),
        ProductQuery(Default::default()),
    )
    .await
    .unwrap();
    let rpc = rpc_body(
        &state,
        &super::super::access::shared_actor(&admin),
        rpc_test_params!(get_config, Default::default()),
    )
    .await;
    assert!(rpc["config"]["provider"].is_string());
    assert_eq!(rpc, serde_json::to_value(expect_success(http.0)).unwrap());

    let invalid_workspace_kind = ClientRequest::decode(
        "workspace/doc/read",
        Some(serde_json::json!({ "kind": "unknown" })),
    )
    .expect_err("invalid workspace kind should fail at protocol decode");
    assert_eq!(invalid_workspace_kind.code, INVALID_PARAMS);

    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn test_plugin_http_and_app_server_adapters_share_service_contract() {
    use talos_config::PluginsRuntimeConfig;
    use talos_plugin::{PluginManager, PluginStateStore};
    use talos_service::plugins::PluginManagerService;
    use talos_types::{
        MarketplaceSourceInput, PluginKind, PluginSearchRefreshPolicy, PluginSearchRequest,
        PluginSearchStatusFilter, PluginSourceAddRequest,
    };

    let temp = tempfile::tempdir().expect("temp dir should exist");
    let repo = temp.path().join("repo");
    let skill_dir = repo.join("skills").join("contract-skill");
    std::fs::create_dir_all(&skill_dir).expect("skill dir should be created");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        r#"---
name: contract-skill
description: Verify shared plugin service contract.
---

Use this skill for protocol contract verification.
"#,
    )
    .expect("skill should be written");

    let (config, workspace_dir) = isolated_test_config();
    let plugin_manager = PluginManagerService::with_manager(PluginManager::with_state_store(
        PluginsRuntimeConfig {
            sources: Vec::new(),
            roots: Vec::new(),
        },
        PluginStateStore::new(temp.path().join("plugin-state")),
    ));
    let mcp = Arc::new(talos_mcp::TalosMcpRuntime::new());
    let owner = mcp.clone();
    let plugin_manager = plugin_manager.with_mcp(
        mcp.clone(),
        Arc::new(move |servers| {
            let prepared = owner.prepare(servers.into_iter().map(Into::into).collect())?;
            Ok(Box::new(move || prepared.publish()))
        }),
        talos_service::plugins::McpCredentialStore::new(temp.path().join("credentials")),
    );
    let state = build_test_state(TestStateConfig {
        base_config: config,
        plugins: Some(plugin_manager),
        ..Default::default()
    })
    .await;

    let added = add_plugin_source_handler(
        State(state.clone()),
        test_actor(),
        super::super::request_scope::ProductJson(PluginSourceAddRequest {
            node_id: None,
            source: MarketplaceSourceInput::LocalFolder {
                path: repo,
                sparse_paths: vec!["skills".to_string()],
            },
            refresh: true,
        }),
    )
    .await
    .expect("HTTP plugin source add should succeed");
    let added = expect_success(added.0);
    assert_eq!(added.plugins[0].metadata.name, "contract-skill");
    assert!(added.warnings.is_empty());

    let actor = talos_service::Actor::regular("static-token");
    let search = PluginSearchRequest {
        node_id: None,
        query: Some("contract".to_string()),
        source_id: Some(added.source.id),
        kind: Some(PluginKind::Skill),
        status: Some(PluginSearchStatusFilter::Any),
        refresh: PluginSearchRefreshPolicy::CacheOnly,
        limit: Some(10),
    };
    let router = test_router(state.clone());
    let http = post_json(
        router,
        rpc_http_path!(search_plugins),
        serde_json::to_vec(&search).unwrap(),
        None,
    )
    .await;
    assert_eq!(http.status(), StatusCode::OK);
    let http: talos_types::ApiResponse<Value> = response_json(http).await;
    let app_server_search =
        rpc_body(&state, &actor, rpc_test_params!(search_plugins, search)).await;
    assert_eq!(app_server_search, expect_success(http));

    assert_eq!(
        app_server_search["plugins"][0]["metadata"]["name"],
        "contract-skill"
    );
    assert_eq!(
        app_server_search["warnings"].as_array().map(Vec::len),
        Some(0)
    );

    // A real JSON HTTP request imports a write-only token; App Server reads and clears the same state.
    let router = test_router(state.clone());
    let response = post_json(
        router,
        "/v1/mcp/servers/import",
        serde_json::json!({
        "json": "{\"mcpServers\":{\"contract_mcp\":{\"url\":\"https://example.com/mcp\",\"headers\":{\"Authorization\":\"Bearer contract-private-token\"}}}}",
        "enable": false, "conflictPolicy": "reject"
    }).to_string(),
        None,
    ).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("contract-private-token"));
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let owner = talos_types::McpDefinitionRef::Plugin {
        install_id: serde_json::from_value(body["data"]["install"]["id"].clone()).unwrap(),
    };
    let authentication = rpc_body(
        &state,
        &actor,
        rpc_test_params!(
            read_mcp_authentication,
            talos_types::McpAuthenticationReadRequest {
                node_id: None,
                server: owner.clone(),
            }
        ),
    )
    .await;
    assert_eq!(authentication["state"]["type"], "credentialsStored");
    let cleared = rpc_body(
        &state,
        &actor,
        rpc_test_params!(
            update_mcp_credentials,
            talos_types::McpCredentialsUpdateRequest {
                node_id: None,
                server: owner,
                change: talos_types::McpCredentialsChange::Clear,
            }
        ),
    )
    .await;
    assert_eq!(cleared["state"]["type"], "missing");

    // Both adapters page the same live connection owner and expose safe errors.
    mcp.prepare(
        ["alpha", "beta"]
            .into_iter()
            .map(|name| talos_types::McpServerRuntimeDescriptor {
                content_revision: None,
                source: talos_types::McpServerSource::Plugin {
                    plugin_id: talos_types::PluginId("fixture".into()),
                    install_id: talos_types::PluginInstallId("fixture".into()),
                },
                server: talos_types::McpServerDefinition {
                    credentials: None,
                    name: name.into(),
                    display_name: None,
                    description: None,
                    transport: talos_types::McpTransportDefinition::Stdio {
                        command: "/missing/private-mcp-command".into(),
                        args: vec![],
                        cwd: None,
                        env: [("API_KEY".into(), "private-mcp-secret".into())].into(),
                    },
                },
            })
            .map(Into::into)
            .collect(),
    )
    .unwrap()
    .publish();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !mcp
            .list_servers(Default::default())
            .unwrap()
            .data
            .iter()
            .all(|server| matches!(server.status, talos_types::McpServerStatus::Failed { .. }))
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let first = expect_success(
        list_mcp_servers_handler(
            State(state.clone()),
            test_actor(),
            super::super::request_scope::ProductQuery(talos_types::McpServerListRequest {
                node_id: None,
                cursor: None,
                limit: Some(1),
            }),
        )
        .await
        .unwrap()
        .0,
    );
    assert_eq!(first.data[0].name, "alpha");
    assert_eq!(first.next_cursor.as_deref(), Some("alpha"));
    let second = rpc_body(
        &state,
        &actor,
        rpc_test_params!(
            list_mcp_servers,
            talos_types::McpServerListRequest {
                node_id: None,
                cursor: first.next_cursor,
                limit: Some(1),
            }
        ),
    )
    .await;
    assert_eq!(second["data"][0]["name"], "beta");
    assert_eq!(second["data"][0]["status"]["status"], "failed");
    assert_eq!(second["data"][0]["toolCount"], 0);
    assert!(second["nextCursor"].is_null());
    assert!(!second.to_string().contains("private-mcp"));
    assert!(list_mcp_servers_handler(
        State(state),
        test_actor(),
        super::super::request_scope::ProductQuery(talos_types::McpServerListRequest {
            node_id: None,
            cursor: None,
            limit: Some(0)
        })
    )
    .await
    .is_err());
    mcp.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn test_search_memory_files_handler_returns_matching_data() {
    let (config, workspace_dir) = isolated_test_config();
    let memory_dir = workspace_dir.join("static-token").join("memory");
    std::fs::create_dir_all(&memory_dir).expect("memory dir should exist");
    std::fs::write(
        memory_dir.join("2026-04-04.md"),
        canonical_memory("stable fact"),
    )
    .expect("memory file should write");
    let state = test_state_with_config(config, false).await;

    let search_data: talos_types::MemorySearchResponse = shared_get(
        &state,
        "/v1/memory/search?query=stable&limit=5",
        rpc_test_params!(
            search_memory,
            serde_json::from_value(serde_json::json!({ "query": "stable", "limit": 5 })).unwrap()
        ),
    )
    .await;
    assert_eq!(search_data.data[0].source.date, "2026-04-04");
    let page: talos_types::MemoryEntryListResponse = shared_get(
        &state,
        "/v1/memory/entries?kinds=fact,task&importance=normal&limit=1",
        rpc_test_params!(
            list_memory_entries,
            talos_types::MemoryEntryListRequest {
                kinds: Some(vec![
                    talos_types::MemoryKind::Fact,
                    talos_types::MemoryKind::Task
                ]),
                importance: Some(talos_types::MemoryImportance::Normal),
                limit: Some(1),
                ..Default::default()
            }
        ),
    )
    .await;
    assert_eq!(page.data, search_data.data);
    assert_eq!(page.next_cursor, None);
    let memory_id = search_data.data[0].memory_id.clone();
    let detail: talos_types::MemoryGetResponse = shared_get(
        &state,
        &format!("/v1/memory/entries/{memory_id}"),
        rpc_test_params!(
            get_memory,
            talos_types::MemoryGetRequest {
                node_id: None,
                memory_id: memory_id.clone()
            }
        ),
    )
    .await;
    assert_eq!(detail.memory.memory_id, memory_id);
    assert!(detail.memory.body.contains("stable fact"));
    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn test_http_server_listen_addr_uses_configured_host() {
    let state = test_state(false).await;
    let server = HttpServer::new(
        state.gateway.clone(),
        state.app.clone(),
        state.event_service.clone(),
        state.auth_service.clone(),
        test_config(),
        "127.0.0.1",
        8080,
    );

    assert_eq!(server.listen_addr(), "127.0.0.1:8080");
}

#[tokio::test]
async fn project_list_http_and_rpc_filter_retained_projects_by_actor_and_computer() {
    use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
    use talos_store::project::ProjectStore;
    use talos_types::ProjectListResponse;

    let owner = test_auth();
    let other = RequestIdentity {
        user_id: "other-user".into(),
        ..test_auth()
    };
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("retained-project");
    let projects = SqliteProjectStore::in_memory().await.unwrap();
    let local = projects
        .create_project_for_owner("local-project", &directory, &owner.user_id)
        .await
        .unwrap();
    let other_proj = projects
        .create_project_for_owner("other-project", &directory, &other.user_id)
        .await
        .unwrap();
    let execution_projects = vec![local.clone(), other_proj.clone()];
    let state = build_test_state(TestStateConfig {
        project_store: Some(Arc::new(projects)),
        execution_projects,
        ..Default::default()
    })
    .await;
    let app = HttpServer::computer_routes().with_state(state.clone());
    let adapter = TalosApplicationAdapter::new(state.gateway.clone(), 32);

    let public_id = "ad2353e8-d6b5-4347-a925-a962934228b5";
    for (authorized_local, expected) in [
        (Some(public_id), Some(vec![local.project_id.as_str()])),
        (Some("different-computer"), None),
        (None, None),
    ] {
        let mut scope = crate::SelectedComputer {
            computer_id: public_id.into(),
            requested_alias: None,
        };
        scope.bind_local_alias(authorized_local);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/projects?nodeId={public_id}"))
                    .extension(owner.clone())
                    .extension(scope)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        if let Some(expected) = expected {
            let listed: ProjectListResponse = response_success_json(response).await;
            assert_eq!(
                listed
                    .projects
                    .iter()
                    .map(|p| p.project_id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        } else {
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
    let local_project = (local.project_id.as_str(), talos_types::LOCAL_COMPUTER_ID);
    let other_project = (
        other_proj.project_id.as_str(),
        talos_types::LOCAL_COMPUTER_ID,
    );
    let cases: &[(_, _, &[_])] = &[
        (
            &owner,
            Some(talos_types::LOCAL_COMPUTER_ID),
            &[local_project],
        ),
        (
            &other,
            Some(talos_types::LOCAL_COMPUTER_ID),
            &[other_project],
        ),
    ];
    for &(actor, node_id, expected) in cases {
        let uri = match node_id {
            Some(node_id) => format!("/v1/projects?nodeId={node_id}"),
            None => "/v1/projects".into(),
        };
        let http = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .extension(actor.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(http.status(), StatusCode::OK);
        let http: ProjectListResponse = response_success_json(http).await;
        let mut bindings: Vec<_> = http
            .projects
            .iter()
            .map(|project| (project.project_id.as_str(), project.node_id.as_str()))
            .collect();
        bindings.sort_unstable();
        let mut expected_sorted = expected.to_vec();
        expected_sorted.sort_unstable();
        assert_eq!(
            bindings, expected_sorted,
            "HTTP list for {}, {node_id:?}",
            actor.user_id
        );
        assert!(http
            .projects
            .iter()
            .all(|project| project.directory == directory));

        let rpc = adapter
            .dispatch(
                &talos_service::Actor::regular(actor.user_id.clone()),
                ClientRequest::decode(
                    "project/list",
                    node_id.map(|node_id| serde_json::json!({ "nodeId": node_id })),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let rpc: ProjectListResponse = serde_json::from_value(rpc.body).unwrap();
        assert_eq!(rpc, http, "RPC list for {}, {node_id:?}", actor.user_id);
    }
    // Project details require the owning Computer even when the binding is retained.
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/projects?nodeId=offline-computer")
                .extension(owner.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(response.status(), StatusCode::OK);
    assert!(adapter
        .dispatch(
            &talos_service::Actor::regular(owner.user_id),
            ClientRequest::decode(
                "project/list",
                Some(serde_json::json!({ "nodeId": "offline-computer" })),
            )
            .unwrap(),
        )
        .await
        .is_err());
}

#[tokio::test]
async fn workspace_info_http_and_rpc_share_actor_scoped_storage_locations() {
    let (config, workspace_dir) = isolated_test_config();
    let expected = talos_types::WorkspaceInfoResponse {
        workspace_id: config.default_workspace_id().into(),
        root_prefix: config
            .workspace_root_prefix(config.default_workspace_id())
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        user_workspace_dir: config
            .resolve_workspace(config.default_workspace_id(), "static-token")
            .unwrap()
            .root
            .to_string_lossy()
            .into_owned(),
    };
    let state = test_state_with_config(config, false).await;
    let actual: talos_types::WorkspaceInfoResponse = shared_get(
        &state,
        "/v1/workspace/info",
        rpc_test_params!(workspace_info, Default::default()),
    )
    .await;
    assert_eq!(actual, expected);
    assert!(!workspace_dir.join("static-token/profile.json").exists());
    std::fs::remove_dir_all(workspace_dir).unwrap();
}

#[tokio::test]
async fn session_list_provider_filters_match_rpc_and_reject_legacy_fields() {
    let state = test_state(false).await;
    for (wire, provider, expected) in [
        ("kernel", talos_types::AgentProviderKind::Kernel, 1),
        ("codex", talos_types::AgentProviderKind::Codex, 0),
    ] {
        let request = SessionListRequest {
            provider_kind: Some(provider),
            limit: Some(1),
            pinned: Some(false),
            without_project: Some(true),
            after: Some("9223372036854775807:session:0".to_string()),
            ..Default::default()
        };
        let data: talos_types::SessionListResponse = shared_get(
            &state,
            &format!("/v1/sessions?providerKind={wire}&limit=1&pinned=false&withoutProject=true&after=9223372036854775807%3Asession%3A0"),
            rpc_test_params!(list_sessions, request),
        )
        .await;
        assert_eq!(data.sessions.len(), expected);
        assert!(data.next_cursor.is_none());
    }
    for field in ["agentId", "includeAgentIdentity"] {
        let response = get_response(
            test_router(state.clone()),
            &format!("/v1/sessions?{field}=true"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            ClientRequest::decode("session/list", Some(serde_json::json!({(field): true})))
                .is_err()
        );
    }
}

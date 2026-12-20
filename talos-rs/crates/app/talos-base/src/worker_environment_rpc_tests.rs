//! Real TLS direct/Connect calls and embedded calls must use the same filesystem owner.
use super::*;
use agent_protocol::{WorkerEnvironment, WorkerEnvironmentContext};
use talos_types::{FsDirectoryCreateRequest, FsDirectoryReadRequest};
use tonic::transport::{Identity, Server, ServerTlsConfig};

#[tokio::test]
async fn embedded_direct_and_outbound_environment_share_paths_under_computer_authorization() {
    environment_transport_scenario(talos_config::AgentNodeTransport::Direct).await;
}

#[tokio::test]
async fn websocket_environment_shares_paths_under_computer_authorization() {
    environment_transport_scenario(talos_config::AgentNodeTransport::Outbound).await;
}

async fn environment_transport_scenario(transport: talos_config::AgentNodeTransport) {
    let fixture = Fixture::new(None).await;
    let response = fixture
        .control
        .register(fixture.registration(&["talos"]))
        .await
        .unwrap()
        .into_inner();
    let Some(pb::register_response::Result::Registered(registration)) = response.result else {
        panic!("register failed")
    };
    let registration = node_pb::decode_registration(registration).unwrap();
    fixture.heartbeat(registration.lease_token.clone()).await;
    let auth = NodeAuth {
        node_id: fixture.credential.node_id.clone(),
        token: registration.lease_token.clone(),
    };
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.workspaces = talos_config::WorkspaceConfig {
        default_workspace_id: "pc".into(),
        definitions: vec![talos_config::WorkspaceDefinition::new("pc", "worker-files")],
    };
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: "Worker model".into(),
        context_window: 32_768,
        ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
    }];
    let skill_root = home.path().join("skills");
    std::fs::create_dir_all(skill_root.join("review")).unwrap();
    std::fs::write(
        skill_root.join("review/SKILL.md"),
        "---\nname: review\ndescription: Review node changes.\n---\n\nUse node evidence.",
    )
    .unwrap();
    config.agent.kernel.plugins.roots = vec![talos_config::PluginRootConfig {
        kind: talos_config::PluginRootKind::Skill,
        path: skill_root.display().to_string(),
        read_only: true,
    }];
    let memory = talos_worker::workspace::MemoryService::new(
        config.clone(),
        Arc::new(
            talos_agent_store::memory::MemoryStore::in_memory()
                .await
                .unwrap(),
        ),
    )
    .unwrap();
    let plugins = talos_worker::manager::plugins::PluginManagerService::with_manager(
        talos_plugin::PluginManager::with_state_store(
            config.agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugins")),
        ),
    );
    let execution_store = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&home.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let environment: Arc<dyn WorkerEnvironment> = Arc::new(
        talos_worker::manager::Manager::new(
            Arc::new(std::sync::RwLock::new(config.clone())),
            Some(home.path().into()),
        )
        .with_worktrees(Arc::new(
            talos_worker::workspace::WorkerWorktreeService::new(
                execution_store,
                config.talos_paths().talos_home.clone(),
            ),
        ))
        .with_memory_service(memory)
        .with_plugin_manager(plugins),
    );
    let adapter = talos_worker::AgentHarnessRpcAdapter::new(
        talos_worker::WorkerExecution::new(
            auth.node_id.clone(),
            Arc::new(std::sync::RwLock::new(config)),
            Vec::new(),
        )
        .with_environment(environment.clone()),
    );
    adapter
        .install_registration(
            registration,
            tokio::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .unwrap();
    let ingress = Ingress::new(fixture.control.clone()).await;
    let node = match transport {
        talos_config::AgentNodeTransport::Outbound => {
            agent_client::AgentNodeClient::connect_websocket(
                &ingress.endpoint,
                ingress.trust.clone(),
            )
            .await
        }
        _ => agent_client::AgentNodeClient::connect(&ingress.endpoint, ingress.trust.clone()).await,
    }
    .unwrap();
    let stop = CancellationToken::new();
    let worker_auth = auth.clone();
    let worker_adapter = adapter.clone();
    let test_adapter = adapter.clone();
    let worker_stop = stop.clone();
    let worker = tokio::spawn(async move {
        talos_worker::run_execution_connection(
            &node,
            worker_auth,
            worker_adapter,
            worker_stop,
            None,
        )
        .await
    });
    // Publication, rather than an arbitrary sleep, is the synchronization point.
    let outbound = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Ok(environment) = fixture
                .publisher
                .coordinator
                .worker_environment(&auth.node_id, "user-1")
                .await
            {
                break environment;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let context = WorkerEnvironmentContext {
        user_id: "user-1".into(),
        username: None,
        workspace_id: None,
    };
    // A published environment must already be able to dispatch its first call.
    // Do not hide Connect handshake ordering behind the later direct TLS setup.
    let first_outbound = outbound.workspace_info(context.clone()).await.unwrap();
    // Keep the real Worker stream idle across probe deadlines, then use its
    // original environment RPC. Matching Pong must keep the carrier available.
    for _ in 0..3 {
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(15)).await;
        tokio::time::resume();
        assert_eq!(
            outbound.workspace_info(context.clone()).await.unwrap(),
            first_outbound
        );
    }
    let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let pem = certificate.cert.pem();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let incoming = futures_util::stream::unfold(listener, |listener| async {
        Some((listener.accept().await.map(|(stream, _)| stream), listener))
    });
    let direct_stop = CancellationToken::new();
    let stopped = direct_stop.clone();
    let server = tokio::spawn(async move {
        Server::builder()
            .tls_config(ServerTlsConfig::new().identity(Identity::from_pem(
                certificate.cert.pem(),
                certificate.signing_key.serialize_pem(),
            )))
            .unwrap()
            .add_service(pb::talos_server_service_server::TalosServerServiceServer::new(adapter))
            .serve_with_incoming_shutdown(incoming, stopped.cancelled_owned())
            .await
            .unwrap();
    });
    let direct = agent_client::AgentEnvironmentClient::connect(
        &format!("https://{address}"),
        agent_client::AgentTlsTrust::Certificate(pem.clone().into_bytes()),
        auth.clone(),
    )
    .await
    .unwrap();
    let expected = environment.workspace_info(context.clone()).await.unwrap();
    assert_eq!(expected.workspace_id, "pc");
    assert_eq!(first_outbound, expected);
    assert_eq!(
        direct.workspace_info(context.clone()).await.unwrap(),
        expected
    );
    assert_eq!(
        outbound.workspace_info(context.clone()).await.unwrap(),
        expected
    );
    // A remote write is immediately visible through embedded/direct reads; a stale
    // version cannot overwrite it. MEMORY.md uses the same node-local writer.
    for kind in [
        talos_types::WorkspaceDocKind::Soul,
        talos_types::WorkspaceDocKind::Memory,
    ] {
        let content = if kind == talos_types::WorkspaceDocKind::Memory {
            talos_memory::UserWorkspaceMemoryDocument::template(
                talos_memory::UserWorkspaceMemoryProducer::new(
                    talos_memory::MemoryAgentId::parse("pc").unwrap(),
                    1_791_720_000,
                ),
            )
            .unwrap()
            .render()
            .unwrap()
        } else {
            "node-local document\n".repeat(160_000)
        };
        let written = outbound
            .write_workspace_doc(
                context.clone(),
                talos_types::WorkspaceDocWriteRequest {
                    node_id: None,
                    agent_id: None,
                    kind,
                    content,
                    expected_version: None,
                },
            )
            .await
            .unwrap();
        let read = talos_types::WorkspaceDocReadRequest {
            node_id: None,
            agent_id: None,
            kind,
        };
        assert_eq!(
            direct
                .read_workspace_doc(context.clone(), read.clone())
                .await
                .unwrap()
                .doc,
            written.doc
        );
        assert_eq!(
            environment
                .read_workspace_doc(context.clone(), read)
                .await
                .unwrap()
                .doc,
            written.doc
        );
        let stale = direct
            .write_workspace_doc(
                context.clone(),
                talos_types::WorkspaceDocWriteRequest {
                    node_id: None,
                    agent_id: None,
                    kind,
                    content: "stale overwrite".into(),
                    expected_version: Some("stale".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(stale.is_code(ErrorCode::Conflict));
    }
    assert_eq!(
        outbound
            .list_workspace_docs(context.clone(), Default::default())
            .await
            .unwrap(),
        environment
            .list_workspace_docs(context.clone(), Default::default())
            .await
            .unwrap()
    );
    verify_memory_and_skills(&context, [&*environment, &direct, &*outbound]).await;
    verify_plugin_reads(&context, &*environment, [&direct, &*outbound]).await;
    let providers = environment
        .list_agent_providers(context.clone())
        .await
        .unwrap();
    assert!(providers.data.iter().any(|provider| provider.provider_kind
        == talos_types::AgentProviderKind::Kernel
        && provider.available));
    assert_eq!(
        direct.list_agent_providers(context.clone()).await.unwrap(),
        providers
    );
    assert_eq!(
        outbound
            .list_agent_providers(context.clone())
            .await
            .unwrap(),
        providers
    );
    let catalog = environment
        .list_models(
            context.clone(),
            agent_protocol::ModelListParams {
                agent_id: None,
                provider_kind: None,
                refresh: false,
            },
        )
        .await
        .unwrap();
    assert!(catalog.default_permission_mode.is_some());
    assert_eq!(
        direct
            .list_models(
                context.clone(),
                agent_protocol::ModelListParams {
                    agent_id: None,
                    provider_kind: None,
                    refresh: false,
                }
            )
            .await
            .unwrap(),
        catalog
    );
    assert_eq!(
        outbound
            .list_models(
                context.clone(),
                agent_protocol::ModelListParams {
                    agent_id: None,
                    provider_kind: None,
                    refresh: false,
                }
            )
            .await
            .unwrap(),
        catalog
    );
    let created = outbound
        .create_directory(
            context.clone(),
            FsDirectoryCreateRequest {
                node_id: None,
                parent: home.path().into(),
                name: "project".into(),
            },
        )
        .await
        .unwrap();
    let params = FsDirectoryReadRequest {
        wake_if_sleeping: None,
        node_id: None,
        path: Some(home.path().into()),
    };
    assert_eq!(
        direct
            .read_directory(context.clone(), params.clone())
            .await
            .unwrap(),
        environment
            .read_directory(context.clone(), params.clone())
            .await
            .unwrap()
    );
    assert_eq!(
        outbound
            .read_directory(context.clone(), params)
            .await
            .unwrap(),
        direct
            .read_directory(
                context.clone(),
                FsDirectoryReadRequest {
                    wake_if_sleeping: None,
                    node_id: None,
                    path: Some(home.path().into())
                }
            )
            .await
            .unwrap()
    );
    assert_eq!(
        outbound
            .validate_project_directory(context.clone(), created.path.clone())
            .await
            .unwrap(),
        created.path
    );
    assert_eq!(
        direct
            .project_status(context.clone(), created.path.clone())
            .await
            .unwrap(),
        outbound
            .project_status(context.clone(), created.path)
            .await
            .unwrap()
    );
    for worker in [&direct as &dyn WorkerEnvironment, &*outbound] {
        use futures_util::StreamExt;
        let mut updates = worker
            .worktree(
                context.clone(),
                talos_types::WorktreeRequest {
                    turn_text: vec![],
                    session_id: "worktree-rpc".into(),
                    operation_id: "list-missing".into(),
                    directory: Some(home.path().join("missing-worktree")),
                    caller: None,
                    command: talos_types::WorktreeCommand::List,
                },
            )
            .await
            .unwrap();
        let error = updates.next().await.unwrap().unwrap_err();
        assert!(error.is_code(talos_error::ErrorCode::ResourceNotFound));
    }
    // The credential authorizes the whole personal Computer. A claimed Session
    // keeps its original filesystem namespace without treating it as an account.
    let original_namespace = WorkerEnvironmentContext {
        user_id: "anonymous".into(),
        ..context.clone()
    };
    assert_eq!(
        outbound
            .workspace_info(original_namespace.clone())
            .await
            .unwrap(),
        direct
            .workspace_info(original_namespace.clone())
            .await
            .unwrap()
    );
    assert!(outbound
        .workspace_info(original_namespace)
        .await
        .unwrap()
        .user_workspace_dir
        .contains("anonymous"));
    assert!(fixture
        .publisher
        .coordinator
        .worker_environment(&auth.node_id, "user-2")
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    let saved_missing = WorkerEnvironmentContext {
        workspace_id: Some("removed".into()),
        ..context.clone()
    };
    assert!(outbound
        .workspace_info(saved_missing)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));

    // Direct and Connect must preserve authentication and command errors in TalosResponse.
    let bad_direct = agent_client::AgentEnvironmentClient::connect(
        &format!("https://{address}"),
        agent_client::AgentTlsTrust::Certificate(pem.into_bytes()),
        NodeAuth {
            node_id: auth.node_id.clone(),
            token: "wrong-lease-token".into(),
        },
    )
    .await
    .unwrap();
    assert!(bad_direct
        .workspace_info(context.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    assert!(bad_direct
        .list_skills(context.clone(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    assert!(bad_direct
        .list_plugin_sources(
            context.clone(),
            talos_types::PluginSourceListRequest { node_id: None }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    {
        use futures_util::StreamExt;
        use pb::talos_request::Payload;
        let bad_lease = [
            Payload::Skill(pb::SkillCommand {
                command: Some(pb::skill_command::Command::List(Default::default())),
            }),
            Payload::Plugins(pb::PluginCommand {
                command: Some(pb::plugin_command::Command::ListPluginSources(
                    Box::default(),
                )),
            }),
            Payload::Environment(pb::EnvironmentCommand {
                command: Some(pb::environment_command::Command::WorkspaceInfo(
                    Box::default(),
                )),
            }),
        ];
        let missing_command = [
            Payload::Skill(Default::default()),
            Payload::Environment(Default::default()),
            Payload::Config(Default::default()),
            Payload::Memory(Default::default()),
            Payload::Desktop(Default::default()),
        ];
        for (payload, token, expected) in bad_lease
            .into_iter()
            .map(|payload| (payload, "wrong-lease-token", ErrorCode::Unauthenticated))
            .chain(
                missing_command
                    .into_iter()
                    .map(|payload| (payload, auth.token.as_str(), ErrorCode::InvalidRequest)),
            )
        {
            let bad_connect_call =
                pb::worker_rpc_call::Request::Talos(Box::new(pb::TalosRequest {
                    header: Some(pb::RequestHeader {
                        auth: Some(pb::NodeAuth {
                            node_id: auth.node_id.clone(),
                            token: token.into(),
                        }),
                        environment: Some(context.clone()),
                    }),
                    payload: Some(payload),
                }));
            let mut connect_replies = test_adapter
                .dispatch_connect(Box::pin(futures_util::stream::iter([Ok(bad_connect_call)])))
                .await
                .unwrap();
            let reply = connect_replies.next().await.unwrap().unwrap();
            let pb::worker_rpc_result::Response::Talos(response) = reply else {
                panic!("expected TalosResponse over Connect");
            };
            let Some(pb::talos_response::Result::Failure(failure)) = response.result else {
                panic!("expected Failure inside TalosResponse");
            };
            assert!(error_pb::decode_failure(*failure)
                .unwrap()
                .is_code(expected));
        }
    }
    direct_stop.cancel();
    server.await.unwrap();
    stop.cancel();
    worker.await.unwrap().unwrap();
    ingress.close().await;
    assert!(fixture
        .publisher
        .coordinator
        .worker_environment(&auth.node_id, "user-1")
        .await
        .is_err());
}

async fn verify_plugin_reads(
    context: &WorkerEnvironmentContext,
    embedded: &dyn WorkerEnvironment,
    remotes: [&dyn WorkerEnvironment; 2],
) {
    use talos_types::{PluginId, PluginListRequest, PluginReadRequest, PluginSourceListRequest};

    let list = PluginListRequest {
        node_id: None,
        kind: None,
        status: None,
        source_id: None,
        include_disabled: true,
    };
    let sources = PluginSourceListRequest { node_id: None };
    let expected = embedded
        .list_plugins(context.clone(), list.clone())
        .await
        .unwrap();
    let expected_sources = embedded
        .list_plugin_sources(context.clone(), sources.clone())
        .await
        .unwrap();
    let missing = PluginReadRequest {
        node_id: None,
        plugin_id: PluginId("missing".into()),
    };
    let expected_error = embedded
        .read_plugin(context.clone(), missing.clone())
        .await
        .unwrap_err();
    let cancelled = agent_protocol::WorkerPluginPrepared {
        preparation_id: "missing-preparation".into(),
    };
    let expected_cancel = embedded
        .cancel_plugin_change(context.clone(), cancelled.clone())
        .await
        .map_err(|error| error.error_code());
    for remote in remotes {
        assert_eq!(
            remote
                .list_plugins(context.clone(), list.clone())
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            remote
                .list_plugin_sources(context.clone(), sources.clone())
                .await
                .unwrap(),
            expected_sources
        );
        assert_eq!(
            remote
                .cancel_plugin_change(context.clone(), cancelled.clone())
                .await
                .map_err(|error| error.error_code()),
            expected_cancel,
        );
        let error = remote
            .read_plugin(context.clone(), missing.clone())
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), expected_error.error_code());
    }
}

/// A versioned write updates the existing index; every transport observes that
/// same file/search result and the configured Skills root, including warnings.
async fn verify_memory_and_skills(
    context: &WorkerEnvironmentContext,
    ports: [&dyn WorkerEnvironment; 3],
) {
    use talos_types::*;
    let timezone = talos_config::parse_timezone("UTC").unwrap();
    let document_context = talos_memory::DreamMemoryDocumentContext::new(
        talos_memory::MemoryAgentId::parse("pc").unwrap(),
        talos_memory::MemoryUserId::parse("user-1").unwrap(),
        talos_memory::DreamMemoryDate::parse("2026-10-11").unwrap(),
        talos_memory::MemoryTimezone::new(timezone),
    );
    let mut document =
        talos_memory::DreamMemoryDocument::new(document_context, 1_791_720_000).unwrap();
    document
        .create_entry(
            talos_memory::DreamMemoryEntry::builder()
                .memory_id(
                    talos_memory::MemoryId::parse("mem_0123456789abcdef0123456789abcdef").unwrap(),
                )
                .title("Node fact")
                .body("Use node evidence")
                .occurred_at(1_791_720_000)
                .kind(MemoryKind::Fact)
                .importance(MemoryImportance::Normal)
                .provenance(talos_memory::DreamMemoryProvenance::UserAuthored)
                .build()
                .unwrap(),
        )
        .unwrap();
    let written = ports[2]
        .write_memory_file(
            context.clone(),
            MemoryFileWriteRequest {
                node_id: None,
                date: "2026-10-11".into(),
                content: document.render().unwrap(),
                expected_version: None,
            },
        )
        .await
        .unwrap();
    let mut expected_search = None;
    for port in ports {
        assert_eq!(
            port.read_memory_file(
                context.clone(),
                MemoryFileReadRequest {
                    node_id: None,
                    date: "2026-10-11".into()
                }
            )
            .await
            .unwrap(),
            MemoryFileReadResponse {
                file: written.file.clone()
            }
        );
        assert_eq!(
            port.list_memory_files(context.clone(), Default::default())
                .await
                .unwrap()
                .data[0]
                .version_token,
            written.file.version_token
        );
        let search = port
            .search_memory(
                context.clone(),
                MemorySearchRequest {
                    node_id: None,
                    query: "evidence".into(),
                    limit: None,
                    kinds: Some(vec![MemoryKind::Fact]),
                    since_at: None,
                    until_at: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(search.data.len(), 1);
        let got = port
            .get_memory(
                context.clone(),
                MemoryGetRequest {
                    node_id: None,
                    memory_id: search.data[0].memory_id.clone(),
                },
            )
            .await
            .unwrap();
        assert_eq!(got.memory.body, "Use node evidence");
        if let Some(expected) = &expected_search {
            assert_eq!(&search, expected);
        } else {
            expected_search = Some(search);
        }
        assert!(port
            .write_memory_file(
                context.clone(),
                MemoryFileWriteRequest {
                    node_id: None,
                    date: "2026-10-11".into(),
                    content: written.file.content.clone() + "\n",
                    expected_version: Some("stale".into())
                }
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));
        let list = port
            .list_skills(context.clone(), Default::default())
            .await
            .unwrap();
        assert_eq!(list.data.len(), 3);
        for name in ["goal", "loop"] {
            assert!(list.data.iter().any(|skill| {
                skill.name == name
                    && skill.scope == talos_types::SkillScope::System
                    && skill.read_only
                    && skill.enabled
            }));
        }
        assert_eq!(
            port.refresh_skills(context.clone(), Default::default())
                .await
                .unwrap(),
            list
        );
        let read = port
            .read_skill(
                context.clone(),
                SkillsReadRequest {
                    node_id: None,
                    selector: SkillSelector::by_name("review"),
                },
            )
            .await
            .unwrap();
        assert!(read.document.contents.contains("Use node evidence."));
        let suggestions = port
            .suggest_skills(
                context.clone(),
                SkillsSuggestRequest {
                    node_id: None,
                    query: "rev".into(),
                    limit: Some(1),
                },
            )
            .await
            .unwrap();
        assert_eq!(suggestions.data[0].name, "review");
        let resolved = port
            .resolve_skills(
                context.clone(),
                SkillsResolveRequest {
                    node_id: None,
                    text: "Use $review".into(),
                    selected: Vec::new(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            resolved.data,
            list.data
                .into_iter()
                .filter(|skill| skill.name == "review")
                .collect::<Vec<_>>()
        );
        assert!(resolved.warnings.is_empty());
        assert!(port
            .read_skill(
                context.clone(),
                SkillsReadRequest {
                    node_id: None,
                    selector: SkillSelector::by_name("missing-skill"),
                },
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::ResourceNotFound));
    }
}

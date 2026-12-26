use super::*;
use talos_app_server::BackgroundTaskDrain;
use tokio::{io::AsyncReadExt, net::TcpListener, sync::oneshot};

#[tokio::test]
async fn stdio_delivery_drain_then_runtime_shutdown_closes_the_execution_once() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "stdio-shutdown");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let drain = crate::ProductDeliveryDrain::new(&runtime).unwrap();
    drain.drain(Duration::from_secs(5)).await.unwrap();
    runtime
        .shutdown()
        .await
        .expect("stdio cleanup must not shut down an already removed Harness");
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(drain);
    drop(runtime);
    fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn stdio_drain_failure_survives_runtime_teardown() {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "stdio-failed-drain");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    runtime.host.stop_background_reconciliation().await.unwrap();
    // Joining a failed task consumes the handle. A second join alone would report success.
    *runtime.host.reconciliation_task.lock().await = Some(tokio::spawn(async {
        panic!("injected reconciliation failure");
    }));
    let drain = crate::ProductDeliveryDrain::new(&runtime).unwrap();
    let failure = drain.drain(Duration::from_secs(5)).await.unwrap_err();
    assert!(failure.to_string().contains("reconciliation task panicked"));
    let shutdown = runtime.shutdown().await.unwrap_err();
    assert_eq!(shutdown.to_string(), failure.to_string());
    assert!(runtime.execution_host.as_ref().unwrap().is_finished());
    runtime.auth_service.shutdown().await;
    drop((drain, runtime));
    fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn runtime_shutdown_stops_local_execution_before_draining_product_facts() {
    use talos_types::{AgentUserContent, AgentUserInput, StartTurnRequest, UserPermissionMode};
    let active_request = || talos_types::SessionActiveTurnRequest {
        session_id: "shutdown-running-turn".into(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (entered, running) = oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).await.unwrap() > 0);
        entered.send(()).unwrap();
        std::future::pending::<()>().await;
        drop(socket);
    });
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "running-shutdown");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"shutdown-upstream","model":"blocked","custom_providers":{
            "shutdown-upstream":{"name":"Shutdown test","protocol":"chat","base_url":endpoint,"models":[{"id":"blocked"}]}
        }
    })).unwrap();
    fs::create_dir_all(config.talos_paths().conf_dir.clone()).unwrap();
    crate::tests::persist_fixture_config(&config);
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let session_id = "shutdown-running-turn";
    runtime
        .gateway
        .start_turn(
            &talos_auth::Actor::auth_disabled(),
            talos_types::talos::SessionSource::http(),
            StartTurnRequest {
                provider_kind: Some(talos_types::AgentProviderKind::Kernel),
                git_placement: None,
                node_id: None,
                session_id: session_id.into(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "Keep running until the execution runtime is stopped.".into(),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: Some("shutdown-request".into()),
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();
    assert!(runtime
        .gateway
        .get_active_turn(&talos_auth::Actor::auth_disabled(), active_request())
        .await
        .unwrap()
        .active_turn
        .is_some());
    let stopped = tokio::time::timeout(Duration::from_secs(5), runtime.shutdown()).await;
    upstream.abort();
    let _ = upstream.await;
    stopped
        .expect("local execution must settle before product delivery is drained")
        .unwrap();
    let terminal = runtime
        .execution
        .as_ref()
        .unwrap()
        .execution_store()
        .terminal_events(session_id, None, 10)
        .await
        .unwrap();
    assert_eq!(terminal.len(), 1);
    assert!(
        matches!(&terminal[0].1.payload, talos_agent_api::AgentEventPayload::TurnFailed(failure) if failure.error.code == talos_error::ErrorCode::Cancelled)
    );
    assert!(runtime
        .execution
        .as_ref()
        .unwrap()
        .execution_store()
        .active_turn_state(session_id)
        .await
        .unwrap()
        .is_none());
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(runtime);
    fs::remove_dir_all(workspace).unwrap();
}

#[cfg(test)]
struct FailingRetiredHarness {
    capabilities: agent_protocol::AgentCapabilities,
    stop_called: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FailingRetiredHarness {
    fn new() -> Self {
        Self {
            capabilities: agent_protocol::AgentCapabilities::default(),
            stop_called: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl agent_protocol::AgentHarness for FailingRetiredHarness {
    fn capabilities(&self) -> &agent_protocol::AgentCapabilities {
        &self.capabilities
    }
    fn session_activity(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: talos_types::SessionActivityAction,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<talos_types::SessionActivityResponse>,
    > {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn model_catalog(
        &self,
        _: talos_config::EffectiveWorkspace,
        _: bool,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<Option<talos_types::ModelListResponse>>,
    > {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn fork_native_session(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: agent_protocol::AgentSessionContext,
        _: String,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn start(
        &self,
        _: agent_protocol::AgentRunParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<agent_protocol::AgentRunExecution>,
    > {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn submit_input(
        &self,
        _: agent_protocol::AgentInputParams,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<agent_protocol::AgentAdmission>>
    {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn interrupt(
        &self,
        _: agent_protocol::AgentInterruptParams,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<talos_agent_api::AgentInterruptOutcome>,
    > {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn compact_session(
        &self,
        _: agent_protocol::AgentContext,
    ) -> agent_protocol::AgentFuture<
        '_,
        agent_protocol::AgentResult<agent_protocol::AgentRunExecution>,
    > {
        Box::pin(async { Err(talos_error::TalosError::internal("unused")) })
    }
    fn clear_session(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn retire_session(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn close_session(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn native_session_title(
        &self,
        _: agent_protocol::AgentSessionContext,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn form_session_memory(
        &self,
        _: agent_protocol::AgentSessionContext,
        _: agent_protocol::MemoryUsageObserver,
        _: tokio_util::sync::CancellationToken,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<Option<u64>>> {
        Box::pin(async { Ok(None) })
    }
    fn stop_execution(
        &self,
        _: Duration,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        self.stop_called
            .store(true, std::sync::atomic::Ordering::Release);
        Box::pin(async { Ok(()) })
    }
    fn drain(
        &self,
        _: Duration,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async {
            Err(talos_error::TalosError::internal(
                "injected harness drain failure",
            ))
        })
    }
    fn shutdown(
        &self,
        _: Duration,
    ) -> agent_protocol::AgentFuture<'_, agent_protocol::AgentResult<()>> {
        Box::pin(async {
            Err(talos_error::TalosError::internal(
                "injected harness shutdown failure",
            ))
        })
    }
}

#[tokio::test]
async fn runtime_shutdown_stops_retired_harness_and_propagates_retired_failure() {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use talos_error::ErrorCode;

    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "runtime-retired-err");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let retired = Arc::new(FailingRetiredHarness::new());
    runtime
        .execution
        .as_ref()
        .unwrap()
        .retire_harness_for_test(Some("failing-retired".into()), retired.clone());
    let err = runtime.shutdown().await.unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert!(retired.stop_called.load(Ordering::Acquire));

    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(runtime);
    fs::remove_dir_all(workspace).unwrap();
}

#[cfg(feature = "server")]
#[tokio::test]
async fn shutdown_server_propagates_shutdown_harnesses_failures() {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use talos_error::ErrorCode;
    use talos_gateway_http::{ServerLifecycle, ServerLifecycleState};

    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, "server-shutdown-err");
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    let runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    let retired = Arc::new(FailingRetiredHarness::new());
    runtime
        .execution
        .as_ref()
        .unwrap()
        .retire_harness_for_test(Some("failing-retired".into()), retired.clone());
    let lifecycle = Arc::new(ServerLifecycle::new());
    let err = crate::application_automation::shutdown_server(
        &runtime.host,
        runtime.execution_host.as_deref(),
        &runtime.automation,
        &runtime.service,
        Some(&runtime.connections_session),
        Some(&runtime.resource_stop),
        &lifecycle,
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert!(retired.stop_called.load(Ordering::Acquire));
    assert!(
        err.to_api_error()
            .message
            .contains("injected harness drain failure"),
        "{err:?}"
    );
    assert_eq!(lifecycle.current(), ServerLifecycleState::Stopped);

    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(runtime);
    fs::remove_dir_all(workspace).unwrap();
}

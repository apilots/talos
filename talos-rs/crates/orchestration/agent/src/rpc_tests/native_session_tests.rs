use super::*;
use agent_protocol::{AgentNativeSessionParams, SessionHistoryCursor};
use talos_agent_api::*;

pub(in crate::harness) fn native_result() -> AgentNativeSessionResult {
    AgentNativeSessionResult::Options {
        config_options: vec![AgentNativeConfigOption {
            config_id: "model".into(),
            name: "Model".into(),
            description: Some("Native model selection".into()),
            category: Some(AgentNativeConfigCategory::Model),
            kind: AgentNativeConfigKind::Select {
                current_value: "exact-model".into(),
                options: AgentNativeConfigChoices::Grouped(vec![AgentNativeConfigGroup {
                    group_id: "vendor".into(),
                    name: "Vendor".into(),
                    options: vec![AgentNativeConfigChoice {
                        value: "exact-model".into(),
                        name: "Exact model".into(),
                        description: None,
                    }],
                }]),
            },
        }],
        available_commands: vec![AgentNativeAvailableCommand::Skill {
            name: "inspect".into(),
            description: "Inspect native history".into(),
            path: Some("/native/skills/inspect".into()),
        }],
    }
}

pub(in crate::harness) fn params(cursor: SessionHistoryCursor) -> AgentNativeSessionParams {
    AgentNativeSessionParams {
        session: session_params(),
        working_directory: Some("/trusted/project".into()),
        expected_history_cursor: cursor,
        command: AgentNativeSessionCommand::Options {
            target: Some(AgentNativeSessionTarget::ListEntry {
                session_id: "native-saved-session".into(),
                page_cursor: Some(String::new()),
                archived: Some(AgentNativeArchiveFilter::Only),
            }),
        },
    }
}

pub(in crate::harness) async fn verify_native_management(
    client: &RemoteAgentClient,
    provider: &FakeProvider,
) {
    let other = client
        .clone()
        .with_coordinator_id(uuid::Uuid::new_v4().to_string())
        .unwrap();
    let mut run = client
        .start(run_params(
            AgentTurnRef::new("session-1", "native-owner-turn"),
            "native-owner-input",
        ))
        .await
        .unwrap();
    run.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    assert!(other
        .manage_native_session(params(Default::default()))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(provider.native_calls.lock().unwrap().is_empty());
    provider.release.notify_waiters();
    while run.events.recv().await.is_some() {}
    let cursor = commit_received_settlement(client, run.settlement.recv().await.unwrap()).await;

    let mut foreign = params(cursor.clone());
    foreign.session.workspace.user_id = "another-user".into();
    // Maintenance validates the existing SessionGate binding before reaching the Store.
    let scope_error = client.manage_native_session(foreign).await.unwrap_err();
    assert!(
        scope_error.is_code(ErrorCode::Conflict),
        "{:?}",
        scope_error.to_api_error()
    );
    let mut stale = cursor.clone();
    stale.history_generation += 1;
    assert!(client
        .manage_native_session(params(stale))
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(provider.native_calls.lock().unwrap().is_empty());

    // An idle Session may move to a new valid Coordinator at its exact causal cursor.
    let request = params(cursor.clone());
    assert_eq!(
        other.manage_native_session(request.clone()).await.unwrap(),
        native_result()
    );
    let mut expected = request;
    expected.session.workspace.root = "/tmp/user-1".into();
    assert_eq!(*provider.native_calls.lock().unwrap(), [expected]);
    let after = client
        .read_session_execution_state(session_params())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.history_cursor, cursor);
    assert_eq!(after.active_turn, None);
}

#[tokio::test]
async fn native_management_tls_preserves_typed_values_and_fences_active_owner() {
    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release).with_native_management(native_result());
    let harness = Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal,
    ));
    let (client, _, pem, endpoint, stop, task) = server(harness).await;
    let wrong = RemoteAgentClient::connect(
        &endpoint,
        agent_client::AgentTlsTrust::Certificate(pem),
        TEST_AGENT_ID.into(),
        NodeAuth {
            node_id: "node-1".into(),
            token: "wrong-lease".into(),
        },
    )
    .await
    .unwrap();
    let lease_error = wrong
        .manage_native_session(params(Default::default()))
        .await
        .unwrap_err();
    assert!(
        lease_error.is_code(ErrorCode::Unauthenticated),
        "{:?}",
        lease_error.to_api_error()
    );
    assert!(provider.native_calls.lock().unwrap().is_empty());
    verify_native_management(&client, &provider).await;
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn native_management_caller_abort_keeps_configuration_reserved_until_worker_completion() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let provider = FakeProvider::new(FakeMode::Release)
            .with_native_management(native_result())
            .with_blocked_native_management();
        let pause = provider.native_pause.as_ref().unwrap().clone();
        let (_home, _provider, adapter, client) =
            library_client_with_provider(provider, None).await;
        let environment = adapter
            .local_environment(NodeAuth {
                node_id: "embedded".into(),
                token: "private-process-credential".into(),
            })
            .unwrap();
        let context = agent_protocol::WorkerEnvironmentContext {
            user_id: "user-1".into(),
            username: None,
            workspace_id: Some("workspace-1".into()),
        };
        let management = tokio::spawn(async move {
            client
                .manage_native_session(params(Default::default()))
                .await
        });
        pause.entered.notified().await;
        management.abort();
        assert!(management.await.unwrap_err().is_cancelled());
        assert!(environment
            .reload_config(context.clone(), Default::default())
            .await
            .unwrap_err()
            .is_code(ErrorCode::ActiveTurnRunning));

        pause.release.notify_one();
        pause.finished.notified().await;
        loop {
            let error = environment
                .reload_config(context.clone(), Default::default())
                .await
                .unwrap_err();
            if error.is_code(ErrorCode::ActiveTurnRunning) {
                tokio::task::yield_now().await;
                continue;
            }
            // This fixture has no environment implementation. Reaching that error
            // proves real configuration admission acquired and released its reservation.
            assert!(error.is_code(ErrorCode::ServiceUnavailable));
            break;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_management_unconfirmed_cleanup_keeps_host_configuration_fenced() {
    for code in [ErrorCode::InvalidRequest, ErrorCode::RunCleanupUnconfirmed] {
        let provider = FakeProvider::new(FakeMode::Release).with_native_failure(code);
        let (_home, provider, adapter, client) = library_client_with_provider(provider, None).await;
        assert!(client
            .manage_native_session(params(Default::default()))
            .await
            .unwrap_err()
            .is_code(code));
        assert_eq!(provider.native_calls.lock().unwrap().len(), 1);
        let environment = adapter
            .local_environment(NodeAuth {
                node_id: "embedded".into(),
                token: "private-process-credential".into(),
            })
            .unwrap();
        let configuration_error = environment
            .reload_config(
                agent_protocol::WorkerEnvironmentContext {
                    user_id: "user-1".into(),
                    username: None,
                    workspace_id: Some("workspace-1".into()),
                },
                Default::default(),
            )
            .await
            .unwrap_err();
        if code == ErrorCode::RunCleanupUnconfirmed {
            assert!(configuration_error.is_code(ErrorCode::ActiveTurnRunning));
            assert!(client
                .manage_native_session(params(Default::default()))
                .await
                .unwrap_err()
                .is_code(ErrorCode::ActiveTurnRunning));
            assert_eq!(provider.native_calls.lock().unwrap().len(), 1);
        } else {
            // Ordinary failures release admission; this fixture then has no environment owner.
            assert!(configuration_error.is_code(ErrorCode::ServiceUnavailable));
        }
    }
}

use super::*;

#[tokio::test]
async fn direct_tls_activity_preserves_child_scope_actions_and_generation_with_owner_fencing() {
    use talos_agent_api::{
        AgentActivityScope, AgentActivityTarget, AgentBackgroundWork, AgentForegroundState,
        AgentSessionActivity, AgentSessionChild, AgentSessionTerminal, AgentSessionTool,
        AgentSessionToolStatus, AgentTerminalSize,
    };
    use talos_types::{
        ExternalInteractionScope, ExternalPermissionOption, ExternalPermissionOptionKind,
        ExternalPermissionParams, ExternalPermissionResponse, ExternalPermissionSubject,
        PendingUserAction, UserActionParams, UserActionResponse, UserActionState,
    };

    let (_directory, journal) = crate::harness::test_support::execution_store().await;
    let provider = FakeProvider::new(FakeMode::Release).with_activity_recording();
    let calls = provider.activity_calls.as_ref().unwrap().clone();
    let harness = Arc::new(Harness::new(
        TEST_AGENT_ID.into(),
        provider.clone(),
        journal.clone(),
    ));
    let (client, _, _, _, stop, task) = server(harness).await;
    assert_eq!(
        client
            .read_session_activity(session_params())
            .await
            .unwrap(),
        None
    );
    let mut execution = client
        .start(run_params(
            AgentTurnRef::new("session-1", "activity-foreground"),
            "message-1",
        ))
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    provider.wait_started().await;
    provider.release.notify_waiters();
    while execution.events.recv().await.is_some() {}
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    let external_scope = ExternalInteractionScope::Session {
        session_id: "native-child".into(),
        tool_call_id: Some("native-call".into()),
    };
    let terminal = AgentSessionTerminal {
        terminal_id: "shared-terminal".into(),
        command: Some("watch".into()),
        cwd: Some("/workspace/native-child".into()),
        output: vec![0xff, 0xf0, 0x9f, 0, 0x1b],
        output_truncated: true,
        exit_status: None,
        size: Some(AgentTerminalSize {
            columns: 120,
            rows: 40,
        }),
        cancellable: true,
    };
    let mut scope = session_params();
    scope.workspace.root = "/tmp/user-1".into();
    let committed = journal
        .append_activity(
            &scope,
            0,
            AgentSessionActivity {
                connection: talos_agent_api::AgentSessionConnectionState::Connected,
                foreground: AgentForegroundState::Idle,
                background: Some(vec![AgentBackgroundWork::Child {
                    session_id: "native-child".into(),
                }]),
                terminals: vec![AgentSessionTerminal {
                    cancellable: false,
                    output: vec![1],
                    ..terminal.clone()
                }],
                children: vec![AgentSessionChild {
                    session_id: "native-child".into(),
                    parent_session_id: None,
                    title: Some("Native child".into()),
                    foreground: AgentForegroundState::Idle,
                    background: Some(vec![AgentBackgroundWork::Terminal {
                        terminal_id: "shared-terminal".into(),
                    }]),
                    background_running: Some(true),
                    cancellable: false,
                    messages: Vec::new(),
                    messages_truncated: false,
                    tools: vec![AgentSessionTool {
                        tool_call_id: "native-call".into(),
                        title: Some("Native command".into()),
                        status: AgentSessionToolStatus::Paused,
                        cancellable: false,
                        arguments: Some(talos_types::ToolArguments::new(
                            serde_json::json!({"path":"native.rs", "exact":18446744073709551615_u64}),
                        )),
                        result: None,
                        references: Vec::new(),
                        locations: Vec::new(),
                    }],
                    terminals: vec![terminal],
                    presentation: Default::default(),
                }],
                pending_actions: vec![PendingUserAction {
                    external_scope: Some(Box::new(external_scope.clone())),
                    action_id: "child-approval".into(),
                    call_id: "native-call".into(),
                    item_id: None,
                    state: UserActionState::Pending,
                    params: UserActionParams::ExternalPermission(ExternalPermissionParams {
                        scope: external_scope,
                        title: "Approve native command".into(),
                        description: Some("Exact child permission".into()),
                        subject: Some(Box::new(ExternalPermissionSubject::ToolCall {
                            call_id: "native-call".into(),
                            title: Some("Native command".into()),
                        })),
                        options: vec![ExternalPermissionOption {
                            id: "allow-specific".into(),
                            label: "Allow once".into(),
                            kind: ExternalPermissionOptionKind::AllowOnce,
                        }],
                    }),
                }],
                ..Default::default()
            },
            101,
        )
        .await
        .unwrap();
    assert_eq!(
        client
            .read_session_activity(session_params())
            .await
            .unwrap(),
        Some(committed.clone())
    );
    let target = AgentActivityTarget::Terminal {
        scope: AgentActivityScope::Child {
            session_id: "native-child".into(),
        },
        terminal_id: "shared-terminal".into(),
    };
    let response =
        UserActionResponse::ExternalPermission(ExternalPermissionResponse::SelectedOption {
            option_id: "allow-specific".into(),
        });
    assert!(client
        .cancel_session_activity(session_params(), 1, target.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(client
        .respond_session_activity(
            session_params(),
            1,
            "child-approval".into(),
            response.clone()
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(client
        .respond_session_activity(
            session_params(),
            0,
            "missing-action".into(),
            response.clone()
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));

    let other = client
        .clone()
        .with_coordinator_id(uuid::Uuid::new_v4().to_string())
        .unwrap();
    assert_eq!(
        other.read_session_activity(session_params()).await.unwrap(),
        Some(committed.clone())
    );
    assert!(other
        .cancel_session_activity(session_params(), 0, target.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(other
        .respond_session_activity(
            session_params(),
            0,
            "child-approval".into(),
            response.clone()
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(calls.lock().unwrap().cancellations.is_empty());
    assert!(calls.lock().unwrap().responses.is_empty());

    client
        .cancel_session_activity(session_params(), 0, target.clone())
        .await
        .unwrap();
    client
        .respond_session_activity(
            session_params(),
            0,
            "child-approval".into(),
            response.clone(),
        )
        .await
        .unwrap();
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.cancellations, [target]);
        assert_eq!(calls.responses, [("child-approval".to_owned(), response)]);
    }
    assert_eq!(
        client
            .read_session_activity(session_params())
            .await
            .unwrap(),
        Some(committed)
    );
    stop.cancel();
    task.await.unwrap();
}

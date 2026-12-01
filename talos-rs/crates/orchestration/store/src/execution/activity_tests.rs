use super::*;
use talos_agent_api::{
    AgentSessionTerminal, AgentTerminalExitStatus, MAX_SESSION_TERMINAL_OUTPUT_BYTES,
};

fn session() -> AgentSessionContext {
    AgentSessionContext {
        agent_id: "agent".into(),
        session_id: "session".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "workspace".into(),
            user_id: "alice".into(),
            root: "/tmp/workspace/alice".into(),
        },
    }
}

async fn open_store(path: &std::path::Path) -> WorkerExecutionStore {
    let store = WorkerExecutionStore::open(path).await.unwrap();
    sqlx::query("INSERT INTO sessions(session_id,binding_json) VALUES (?,?)")
        .bind(&session().session_id)
        .bind(encode(&session()).unwrap())
        .execute(&store.pool)
        .await
        .unwrap();
    store
}

fn activity() -> AgentSessionActivity {
    AgentSessionActivity {
        foreground: AgentForegroundState::Idle,
        background: Some(vec![talos_agent_api::AgentBackgroundWork::Terminal {
            terminal_id: "terminal".into(),
        }]),
        terminals: vec![AgentSessionTerminal {
            terminal_id: "terminal".into(),
            command: Some("watch".into()),
            cwd: None,
            output: vec![0xf0, 0x9f],
            output_truncated: false,
            exit_status: None,
            size: None,
            cancellable: true,
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn idle_session_activity_survives_restart_without_a_foreground_turn() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = open_store(&path).await;
    let committed = store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap();
    store.pool.close().await;
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        reopened.activity_snapshot(&session()).await.unwrap(),
        Some(committed)
    );
    assert_eq!(
        reopened
            .execution_state(&session())
            .await
            .unwrap()
            .unwrap()
            .active_turn,
        None
    );
}

#[tokio::test]
async fn binding_scope_rejects_reads_writes_and_cancellation_for_another_user() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap();
    let mut unauthorized = session();
    unauthorized.workspace.user_id = "bob".into();
    for error in [
        store.activity_snapshot(&unauthorized).await.unwrap_err(),
        store
            .append_activity(&unauthorized, 0, activity(), 101)
            .await
            .unwrap_err(),
        store
            .activity_cancel_target(
                &unauthorized,
                0,
                &AgentActivityTarget::Terminal {
                    scope: talos_agent_api::AgentActivityScope::Root,
                    terminal_id: "terminal".into(),
                },
            )
            .await
            .unwrap_err(),
    ] {
        assert!(error.is_code(ErrorCode::PermissionDenied));
    }
}

#[tokio::test]
async fn clearing_fences_old_activity_publishers_and_cancellation_generation() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let previous = store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap();
    store.clear(&session()).await.unwrap();
    assert!(store
        .append_activity(&session(), 0, activity(), 101)
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert!(store
        .activity_cancel_target(
            &session(),
            previous.cursor.generation,
            &AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Root,
                terminal_id: "terminal".into(),
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    assert_eq!(store.activity_snapshot(&session()).await.unwrap(), None);
    let current = store
        .append_activity(&session(), 1, activity(), 102)
        .await
        .unwrap();
    assert_eq!(current.cursor.generation, 1);
    assert!(current.cursor.offset > previous.cursor.offset);
}

#[tokio::test]
async fn targeted_cancel_requires_live_capability_without_inventing_completion() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let target = AgentActivityTarget::Terminal {
        scope: talos_agent_api::AgentActivityScope::Root,
        terminal_id: "terminal".into(),
    };
    let committed = store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap();
    store
        .activity_cancel_target(&session(), 0, &target)
        .await
        .unwrap();
    assert_eq!(
        store.activity_snapshot(&session()).await.unwrap(),
        Some(committed)
    );
    let mut exited = activity();
    exited.terminals[0].exit_status = Some(AgentTerminalExitStatus {
        exit_code: None,
        signal: None,
    });
    exited.background = Some(Vec::new());
    store
        .append_activity(&session(), 0, exited, 101)
        .await
        .unwrap();
    assert!(store
        .activity_cancel_target(&session(), 0, &target)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn foreground_cancel_requires_a_connected_known_active_root_without_inventing_completion() {
    use talos_agent_api::AgentSessionConnectionState::{Connected, Disconnected, Unknown};
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    for (connection, foreground, cancellable) in [
        (Connected, AgentForegroundState::Running, true),
        (Connected, AgentForegroundState::RequiresAction, true),
        (Connected, AgentForegroundState::Idle, false),
        (Connected, AgentForegroundState::Unknown, false),
        (Disconnected, AgentForegroundState::Running, false),
        (Disconnected, AgentForegroundState::RequiresAction, false),
        (Unknown, AgentForegroundState::Running, false),
        (Unknown, AgentForegroundState::RequiresAction, false),
    ] {
        let committed = store
            .append_activity(
                &session(),
                0,
                AgentSessionActivity {
                    connection,
                    foreground,
                    ..activity()
                },
                100,
            )
            .await
            .unwrap();
        let result = store
            .activity_cancel_target(&session(), 0, &AgentActivityTarget::Foreground)
            .await;
        if cancellable {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().is_code(ErrorCode::InvalidRequest));
        }
        assert_eq!(
            store.activity_snapshot(&session()).await.unwrap(),
            Some(committed)
        );
    }
    assert!(store
        .activity_cancel_target(&session(), 1, &AgentActivityTarget::Foreground)
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    let mut unauthorized = session();
    unauthorized.workspace.user_id = "bob".into();
    assert!(store
        .activity_cancel_target(&unauthorized, 0, &AgentActivityTarget::Foreground)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn retired_sessions_reject_activity_reads_and_writes() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap();
    store.retire(&session()).await.unwrap();
    assert!(store
        .activity_snapshot(&session())
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
    assert!(store
        .append_activity(&session(), 1, activity(), 101)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
}

#[tokio::test]
async fn oversized_terminal_output_is_rejected_before_persistence() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let mut oversized = activity();
    oversized.terminals[0].output = vec![0; MAX_SESSION_TERMINAL_OUTPUT_BYTES + 1];
    assert!(store
        .append_activity(&session(), 0, oversized, 100)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionBudgetExceeded));
    assert_eq!(store.activity_snapshot(&session()).await.unwrap(), None);
}

#[tokio::test]
async fn a_session_without_worker_execution_has_no_activity_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("execution.sqlite"))
        .await
        .unwrap();
    assert_eq!(store.activity_snapshot(&session()).await.unwrap(), None);
    assert!(store
        .append_activity(&session(), 0, activity(), 100)
        .await
        .unwrap_err()
        .is_code(ErrorCode::SessionNotFound));
}

fn pending_action() -> talos_types::PendingUserAction {
    talos_types::PendingUserAction {
        external_scope: None,
        action_id: "approval".into(),
        call_id: "child-tool".into(),
        item_id: None,
        state: talos_types::UserActionState::Pending,
        params: talos_types::UserActionParams::ExternalPermission(
            talos_types::ExternalPermissionParams {
                scope: talos_types::ExternalInteractionScope::Session {
                    session_id: "child".into(),
                    tool_call_id: Some("child-tool".into()),
                },
                title: "Approve child command".into(),
                description: None,
                subject: Some(Box::new(talos_types::ExternalPermissionSubject::ToolCall {
                    call_id: "child-tool".into(),
                    title: Some("Child tool".into()),
                })),
                options: vec![talos_types::ExternalPermissionOption {
                    id: "allow".into(),
                    label: "Allow once".into(),
                    kind: talos_types::ExternalPermissionOptionKind::AllowOnce,
                }],
            },
        ),
    }
}

#[tokio::test]
async fn repeated_updates_retain_only_the_latest_snapshot_and_recover_facts_with_monotonic_cursors()
{
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = open_store(&path).await;
    let mut other = session();
    other.session_id = "other-session".into();
    sqlx::query("INSERT INTO sessions(session_id,binding_json) VALUES (?,?)")
        .bind(&other.session_id)
        .bind(encode(&other).unwrap())
        .execute(&store.pool)
        .await
        .unwrap();
    let other_snapshot = AgentSessionActivity {
        connection: talos_agent_api::AgentSessionConnectionState::Disconnected,
        ..Default::default()
    };
    let other_committed = store
        .append_activity(&other, 0, other_snapshot, 99)
        .await
        .unwrap();
    let mut current = activity();
    current.connection = talos_agent_api::AgentSessionConnectionState::Connected;
    current.foreground = AgentForegroundState::Running;
    current.pending_actions.push(pending_action());
    let mut accepted = pending_action();
    accepted.action_id = "accepted".into();
    accepted.state = talos_types::UserActionState::ResponseAccepted;
    current.pending_actions.push(accepted);
    let mut latest = store
        .append_activity(&session(), 0, current.clone(), 100)
        .await
        .unwrap();
    for revision in 1..=256_i64 {
        current.terminals[0].output = revision.to_le_bytes().to_vec();
        current.terminals[0].output.push(0xff);
        let committed = store
            .append_activity(&session(), 0, current.clone(), 100 + revision)
            .await
            .unwrap();
        assert!(committed.cursor.offset > latest.cursor.offset);
        latest = committed;
    }
    let retained: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_activity")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(retained, 2);
    assert_eq!(
        store.activity_snapshot(&session()).await.unwrap(),
        Some(latest.clone())
    );
    assert_eq!(
        store.activity_snapshot(&other).await.unwrap(),
        Some(other_committed.clone())
    );
    store.pool.close().await;

    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(
        reopened.activity_snapshot(&session()).await.unwrap(),
        Some(latest.clone())
    );
    assert_eq!(reopened.recover_activity_connections().await.unwrap(), 1);
    let recovered = reopened
        .activity_snapshot(&session())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.cursor.generation, latest.cursor.generation);
    assert!(recovered.cursor.offset > latest.cursor.offset);
    let mut expected = latest.activity;
    expected.connection = talos_agent_api::AgentSessionConnectionState::Disconnected;
    for action in &mut expected.pending_actions {
        action.state = talos_types::UserActionState::ExecutionUnknown;
    }
    assert_eq!(recovered.activity, expected);
    assert_eq!(
        reopened.activity_snapshot(&other).await.unwrap(),
        Some(other_committed)
    );
    let retained: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_activity")
        .fetch_one(&reopened.pool)
        .await
        .unwrap();
    assert_eq!(retained, 2);
    assert_eq!(reopened.recover_activity_connections().await.unwrap(), 0);
    assert_eq!(
        reopened.activity_snapshot(&session()).await.unwrap(),
        Some(recovered)
    );
}

#[tokio::test]
async fn session_action_response_validates_the_exact_pending_option_without_claiming_completion() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let mut activity = activity();
    activity.pending_actions.push(pending_action());
    let committed = store
        .append_activity(&session(), 0, activity, 100)
        .await
        .unwrap();
    let response = talos_types::UserActionResponse::ExternalPermission(
        talos_types::ExternalPermissionResponse::SelectedOption {
            option_id: "allow".into(),
        },
    );
    store
        .activity_response_action(&session(), 0, "approval", &response)
        .await
        .unwrap();
    assert_eq!(
        store.activity_snapshot(&session()).await.unwrap(),
        Some(committed)
    );
    let invalid = talos_types::UserActionResponse::ExternalPermission(
        talos_types::ExternalPermissionResponse::SelectedOption {
            option_id: "missing".into(),
        },
    );
    assert!(store
        .activity_response_action(&session(), 0, "approval", &invalid)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(store
        .activity_response_action(&session(), 0, "missing", &response)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(store
        .activity_response_action(&session(), 1, "approval", &response)
        .await
        .unwrap_err()
        .is_code(ErrorCode::EventCursorExpired));
    let mut other_user = session();
    other_user.workspace.user_id = "bob".into();
    assert!(store
        .activity_response_action(&other_user, 0, "approval", &response)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn replaced_or_resolved_session_actions_reject_old_responses() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let mut current = activity();
    let mut action = pending_action();
    action.state = talos_types::UserActionState::Resolved;
    current.pending_actions.push(action);
    store
        .append_activity(&session(), 0, current, 100)
        .await
        .unwrap();
    let response = talos_types::UserActionResponse::ExternalPermission(
        talos_types::ExternalPermissionResponse::Cancelled,
    );
    assert!(store
        .activity_response_action(&session(), 0, "approval", &response)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    store
        .append_activity(&session(), 0, activity(), 101)
        .await
        .unwrap();
    assert!(store
        .activity_response_action(&session(), 0, "approval", &response)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
}

fn child_with_terminal(session_id: &str, cancellable: bool) -> talos_agent_api::AgentSessionChild {
    let mut terminal = activity().terminals.remove(0);
    terminal.cancellable = cancellable;
    talos_agent_api::AgentSessionChild {
        messages_truncated: false,
        presentation: Default::default(),
        session_id: session_id.into(),
        parent_session_id: None,
        title: None,
        messages: Vec::new(),
        tools: Vec::new(),
        terminals: vec![terminal],
        background: Some(vec![talos_agent_api::AgentBackgroundWork::Terminal {
            terminal_id: "terminal".into(),
        }]),
        foreground: AgentForegroundState::Idle,
        background_running: Some(true),
        cancellable: false,
    }
}

#[tokio::test]
async fn child_terminal_capability_is_scoped_independently_from_root_siblings_and_child_cancel() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let mut current = activity();
    current.terminals[0].cancellable = false;
    current.children = vec![
        child_with_terminal("child-a", true),
        child_with_terminal("child-b", false),
    ];
    store
        .append_activity(&session(), 0, current, 100)
        .await
        .unwrap();
    let child_target = |id: &str| AgentActivityTarget::Terminal {
        scope: AgentActivityScope::Child {
            session_id: id.into(),
        },
        terminal_id: "terminal".into(),
    };
    store
        .activity_cancel_target(&session(), 0, &child_target("child-a"))
        .await
        .unwrap();
    assert!(store
        .activity_cancel_target(&session(), 0, &child_target("child-b"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(store
        .activity_cancel_target(&session(), 0, &child_target("missing"))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(store
        .activity_cancel_target(
            &session(),
            0,
            &AgentActivityTarget::Terminal {
                scope: AgentActivityScope::Root,
                terminal_id: "terminal".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(store
        .activity_cancel_target(
            &session(),
            0,
            &AgentActivityTarget::Child {
                session_id: "child-a".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn idle_child_cancellation_does_not_claim_to_stop_its_background_terminal() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    let mut current = activity();
    let mut child = child_with_terminal("child", true);
    child.cancellable = true;
    current.children.push(child);
    store
        .append_activity(&session(), 0, current, 100)
        .await
        .unwrap();
    assert!(store
        .activity_cancel_target(
            &session(),
            0,
            &AgentActivityTarget::Child {
                session_id: "child".into()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn restart_marks_connection_and_pending_actions_unknown_without_settling_background_work() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("execution.sqlite");
    let store = open_store(&path).await;
    let mut original = activity();
    original.connection = talos_agent_api::AgentSessionConnectionState::Connected;
    original.foreground = AgentForegroundState::Running;
    original.pending_actions.push(pending_action());
    let mut accepted = pending_action();
    accepted.action_id = "accepted".into();
    accepted.state = talos_types::UserActionState::ResponseAccepted;
    original.pending_actions.push(accepted);
    store
        .append_activity(&session(), 0, original.clone(), 100)
        .await
        .unwrap();
    store.pool.close().await;
    let reopened = WorkerExecutionStore::open(&path).await.unwrap();
    assert_eq!(reopened.recover_activity_connections().await.unwrap(), 1);
    let recovered = reopened
        .activity_snapshot(&session())
        .await
        .unwrap()
        .unwrap();
    let mut expected = original;
    expected.connection = talos_agent_api::AgentSessionConnectionState::Disconnected;
    for action in &mut expected.pending_actions {
        action.state = talos_types::UserActionState::ExecutionUnknown;
    }
    assert_eq!(recovered.activity, expected);
    assert_eq!(reopened.recover_activity_connections().await.unwrap(), 0);
    assert_eq!(
        reopened.activity_snapshot(&session()).await.unwrap(),
        Some(recovered)
    );
}

#[tokio::test]
async fn restart_does_not_create_an_activity_journal_for_an_unexecuted_session() {
    let directory = tempfile::tempdir().unwrap();
    let store = open_store(&directory.path().join("execution.sqlite")).await;
    assert_eq!(store.recover_activity_connections().await.unwrap(), 0);
    assert_eq!(store.activity_snapshot(&session()).await.unwrap(), None);
}

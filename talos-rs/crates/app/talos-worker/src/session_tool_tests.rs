use super::*;
use crate::rpc_host::tests::UnusedFiles;
use crate::{TalosWorker, TalosWorkerResources};
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentInputParams,
    AgentRunCheckpoint, AgentRunIntent, AgentRunParams, AgentSessionContext,
};
use std::collections::BTreeSet;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};
use talos_config::{Config, EffectiveWorkspace, TalosPaths};
use talos_tools::tools::session::session_model_envelope_bytes;
use talos_tools::{ToolContext, ToolDispatchOutcome, ToolRegistry};
use talos_types::{
    AgentPath, ModelRef, ModelSelection, SessionToolListResult, SessionTreeIdentity,
};

fn session_ctx(session_id: &str, user_id: &str, workspace_id: &str) -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: "agent-1".into(),
        session_id: session_id.into(),
        workspace: EffectiveWorkspace {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
            root: "/tmp/worker".into(),
        },
    }
}

async fn seed_run(
    store: &WorkerExecutionStore,
    session: &AgentSessionContext,
    turn_id: &str,
    project_id: Option<&str>,
    tree_identity: SessionTreeIdentity,
    occurred_at: i64,
    active: bool,
) {
    let command = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity,
                history_cursor: None,
                session: session.clone(),
                turn_id: turn_id.into(),
                project_id: project_id.map(str::to_string),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: ModelSelection {
                    model_ref: ModelRef {
                        provider: "kernel".into(),
                        id: "test-model".into(),
                    },
                    reasoning_effort: None,
                    agent_options: None,
                },
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: format!("msg-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: occurred_at,
                completed_at: Some(occurred_at),
            },
            intent: AgentRunIntent::Start,
        }),
    };
    let started = AgentEvent {
        identity: AgentTurnRef::new(&session.session_id, turn_id),
        sequence: 1,
        occurred_at,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    let checkpoint = AgentRunCheckpoint {
        last_sequence: 1,
        messages: vec![],
        metrics: AgentRunMetrics::default(),
    };
    store
        .admit(session, &command, vec![started], &checkpoint)
        .await
        .unwrap();
    if !active {
        let done = AgentEvent {
            identity: AgentTurnRef::new(&session.session_id, turn_id),
            sequence: 2,
            occurred_at,
            payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                stop_reason: AgentStopReason::EndTurn,
            }),
        };
        let done_checkpoint = AgentRunCheckpoint {
            last_sequence: 2,
            messages: vec![],
            metrics: AgentRunMetrics::default(),
        };
        store
            .append(
                session,
                vec![done],
                &done_checkpoint,
                Some(AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics: AgentRunMetrics::default(),
                }),
            )
            .await
            .unwrap();
    }
}

async fn seed_input_only(store: &WorkerExecutionStore, session: &AgentSessionContext) {
    let command = AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            command: None,
            agent_id: session.agent_id.clone(),
            identity: AgentTurnRef::new(&session.session_id, "turn-input"),
            input: AgentMessage {
                message_id: "msg-input".into(),
                turn_id: "turn-input".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![],
                created_at: 200,
                completed_at: Some(200),
            },
        }),
    };
    let started = AgentEvent {
        identity: AgentTurnRef::new(&session.session_id, "turn-input"),
        sequence: 1,
        occurred_at: 200,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    store
        .admit(
            session,
            &command,
            vec![started],
            &AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
}

fn caller_context(
    registry: &ToolRegistry,
    session_id: &str,
    user_id: &str,
    turn_id: &str,
) -> ToolContext {
    registry
        .build_context(session_id, user_id, None)
        .with_turn_id(turn_id)
        .with_agent_id("agent-1")
}

#[path = "session_read_tests.rs"]
mod read_tests;

async fn invoke_list(
    registry: &ToolRegistry,
    context: ToolContext,
    args: serde_json::Value,
) -> TalosResult<SessionToolListResult> {
    invoke_session(registry, context, args).await
}

async fn invoke_session<T: serde::de::DeserializeOwned>(
    registry: &ToolRegistry,
    context: ToolContext,
    args: serde_json::Value,
) -> TalosResult<T> {
    let max_bytes = context
        .kernel_config()
        .map_or(MAX_SESSION_SERIALIZED_BYTES, |config| {
            config.tool_result_max_bytes
        });
    let invocation = registry.build_function_invocation("call-session", "session", args)?;
    let outcome = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .map_err(|failure| failure.into_error())?;
    let ToolDispatchOutcome::Executed { payload } = outcome else {
        panic!("session must never suspend for approval UI");
    };
    let payload_bytes = payload.content().len();
    assert!(
        payload_bytes <= MAX_SESSION_RESULT_BYTES,
        "payload exceeded 7500 bytes: {payload_bytes}"
    );
    let serialized_bytes = session_model_envelope_bytes(&payload)?;
    assert!(
        serialized_bytes <= MAX_SESSION_SERIALIZED_BYTES.min(max_bytes),
        "serialized envelope exceeded 10000 bytes: {serialized_bytes}"
    );
    Ok(serde_json::from_value(payload.structured_content().unwrap().clone()).unwrap())
}

#[tokio::test]
async fn real_store_and_tool_wiring_isolate_scope_cursors_and_preserve_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("worker.sqlite");
    let store = Arc::new(WorkerExecutionStore::open(&db_path).await.unwrap());

    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_session_control(Arc::new(WorkerSessionToolControl::for_test(store.clone())));

    // Live caller session in (alice, ws-1, proj-1).
    let caller = session_ctx("caller-1", "alice", "ws-1");
    seed_run(
        &store,
        &caller,
        "turn-live",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    // Mix accounts, workspaces, project assignments and excluded targets.
    let bob = session_ctx("bob-s", "bob", "ws-1");
    seed_run(
        &store,
        &bob,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        500,
        true,
    )
    .await;
    let other_ws = session_ctx("ws2-s", "alice", "ws-2");
    seed_run(
        &store,
        &other_ws,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        400,
        true,
    )
    .await;
    let other_proj = session_ctx("proj2-s", "alice", "ws-1");
    seed_run(
        &store,
        &other_proj,
        "t1",
        Some("proj-2"),
        SessionTreeIdentity::Primary,
        300,
        true,
    )
    .await;
    let no_proj = session_ctx("noproj-s", "alice", "ws-1");
    seed_run(
        &store,
        &no_proj,
        "t1",
        None,
        SessionTreeIdentity::Primary,
        290,
        true,
    )
    .await;
    let child = session_ctx("child-s", "alice", "ws-1");
    seed_run(
        &store,
        &child,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("caller-1", "turn-live"),
            tree_root_session_id: "caller-1".into(),
            path: AgentPath::root().join("worker").unwrap(),
        },
        280,
        true,
    )
    .await;
    let retired = session_ctx("retired-s", "alice", "ws-1");
    seed_run(
        &store,
        &retired,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        270,
        false,
    )
    .await;
    store.retire(&retired).await.unwrap();
    let unknown = session_ctx("unknown-s", "alice", "ws-1");
    seed_input_only(&store, &unknown).await;

    // Visible target sessions, including equal sort keys (100).
    let s_b = session_ctx("target-b", "alice", "ws-1");
    seed_run(
        &store,
        &s_b,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        100,
        true,
    )
    .await;
    let s_a = session_ctx("target-a", "alice", "ws-1");
    seed_run(
        &store,
        &s_a,
        "t1",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        100,
        false,
    )
    .await;

    // Page through proj-1 with limit = 1 to verify cross-workspace visibility, equal sort keys, and no skipped rows.
    let ctx = caller_context(&registry, "caller-1", "alice", "turn-live");
    let p1 = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "limit": 1, "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        p1.data,
        vec![talos_types::SessionToolListItem {
            session_id: "ws2-s".into(),
            has_active_turn: true,
        }]
    );
    let c1 = p1.next_cursor.clone().unwrap();

    let p2 = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "cursor": c1, "limit": 1, "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        p2.data,
        vec![talos_types::SessionToolListItem {
            session_id: "target-a".into(),
            has_active_turn: false,
        }]
    );
    let c2 = p2.next_cursor.clone().unwrap();

    let p3 = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "cursor": c2, "limit": 1, "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        p3.data,
        vec![talos_types::SessionToolListItem {
            session_id: "target-b".into(),
            has_active_turn: true,
        }]
    );
    let c3 = p3.next_cursor.clone().unwrap();

    let p4 = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "cursor": c3, "limit": 1, "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert_eq!(
        p4.data,
        vec![talos_types::SessionToolListItem {
            session_id: "caller-1".into(),
            has_active_turn: true,
        }]
    );
    assert_eq!(p4.next_cursor, None);

    for target in ["bob-s", "absent", "child-s", "retired-s", "unknown-s"] {
        assert!(
            invoke_session::<talos_types::SessionToolReadResult>(
                &registry,
                ctx.clone(),
                serde_json::json!({"action":"read","sessionId":target})
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied),
            "{target}"
        );
    }

    // Cursor isolation: reject cursor across user, caller, mismatched projectId filter, and malformed input.
    for (id, user) in [
        ("bob-s", "bob"),
        ("target-b", "alice"),
        ("ws2-s", "alice"),
        ("proj2-s", "alice"),
        ("noproj-s", "alice"),
    ] {
        let other = caller_context(&registry, id, user, "t1");
        assert!(invoke_list(
            &registry,
            other,
            serde_json::json!({"action": "list", "cursor": c1, "projectId": "proj-1"})
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidCursor));
    }
    for bad_filter_args in [
        serde_json::json!({"action": "list", "cursor": c1}),
        serde_json::json!({"action": "list", "cursor": c1, "projectId": "proj-2"}),
    ] {
        assert!(invoke_list(&registry, ctx.clone(), bad_filter_args)
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidCursor));
    }
    for id in ["target-a", "retired-s", "absent"] {
        let stale = caller_context(&registry, id, "alice", "t1");
        assert!(
            invoke_list(&registry, stale, serde_json::json!({"action": "list"}))
                .await
                .unwrap_err()
                .is_code(ErrorCode::PermissionDenied)
        );
    }
    assert!(invoke_list(
        &registry,
        caller_context(&registry, "caller-1", "alice", "wrong-turn"),
        serde_json::json!({"action": "list"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::PermissionDenied));
    assert!(invoke_list(
        &registry,
        registry
            .build_context("caller-1", "alice", None)
            .with_turn_id("turn-live")
            .with_agent_id("wrong-agent"),
        serde_json::json!({"action": "list"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::PermissionDenied));
    assert!(invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "cursor": "forged-cursor"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidCursor));

    // Unassigned caller sees all live sessions for the account (incl. no-project, across workspaces/projects)
    // and can filter any projectId.
    let unassigned = caller_context(&registry, "noproj-s", "alice", "t1");
    let page = invoke_list(
        &registry,
        unassigned.clone(),
        serde_json::json!({"action": "list"}),
    )
    .await
    .unwrap();
    assert_eq!(
        page.data
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        ["ws2-s", "proj2-s", "noproj-s", "target-a", "target-b", "caller-1"]
    );
    let unfiltered = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action":"list", "limit":1}),
    )
    .await
    .unwrap();
    let cursor = unfiltered.next_cursor.unwrap();
    assert!(invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action":"list","cursor":cursor,"projectId":"proj-1"})
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidCursor));
    assert_eq!(page.next_cursor, None);

    let unassigned_proj1 = invoke_list(
        &registry,
        unassigned,
        serde_json::json!({"action": "list", "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert!(unassigned_proj1
        .data
        .iter()
        .any(|entry| entry.session_id == "ws2-s"));

    // Caller in proj-1 can filter any other projectId (e.g. proj-2).
    let proj2_page = invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "projectId": "proj-2"}),
    )
    .await
    .unwrap();
    assert_eq!(
        proj2_page.data,
        vec![talos_types::SessionToolListItem {
            session_id: "proj2-s".into(),
            has_active_turn: true,
        }]
    );
    assert_eq!(proj2_page.next_cursor, None);

    // Forged caller data in tool arguments and forged ToolContext vs saved binding.
    assert!(invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "userId": "bob"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));

    assert!(invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "list", "projectId": "   "}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));

    assert!(invoke_list(
        &registry,
        ctx.clone(),
        serde_json::json!({"action": "send", "sessionId": "target-a"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));

    let forged_user_ctx = caller_context(&registry, "caller-1", "bob", "turn-live");
    assert!(invoke_list(
        &registry,
        forged_user_ctx,
        serde_json::json!({"action": "list"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::PermissionDenied));

    // The active caller binding establishes account ownership without project metadata.
    let unknown_caller_ctx = registry
        .build_context("unknown-s", "alice", None)
        .with_turn_id("turn-input")
        .with_agent_id("agent-1");
    let unknown_caller_page = invoke_list(
        &registry,
        unknown_caller_ctx,
        serde_json::json!({"action": "list", "projectId": "proj-1"}),
    )
    .await
    .unwrap();
    assert!(unknown_caller_page
        .data
        .iter()
        .any(|entry| entry.session_id == "caller-1"));

    // Fork, clear, and restart: scope survives, and caller clear invalidates old cursor.
    let forked = session_ctx("target-fork", "alice", "ws-1");
    store
        .fork_session_history(&s_a, &forked, "t1", async { Ok(()) })
        .await
        .unwrap();
    store.clear(&s_a, 0).await.unwrap();
    store.clear(&forked, 0).await.unwrap();

    // Finish caller turn, clear caller, and reopen store (simulates Worker restart).
    let caller_done = AgentEvent {
        identity: AgentTurnRef::new("caller-1", "turn-live"),
        sequence: 2,
        occurred_at: 10,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    };
    store
        .append(
            &caller,
            vec![caller_done],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
    store.clear(&caller, 0).await.unwrap();
    drop(ctx);
    drop(registry);
    drop(store);

    let reopened = Arc::new(WorkerExecutionStore::open(&db_path).await.unwrap());
    seed_run(
        &reopened,
        &caller,
        "turn-new",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;
    let restarted_registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&restarted_registry);
    restarted_registry.set_session_control(Arc::new(WorkerSessionToolControl::for_test(reopened)));

    // Stale cursor from pre-clear generation must be rejected.
    let restarted_ctx = caller_context(&restarted_registry, "caller-1", "alice", "turn-new");
    assert!(invoke_list(
        &restarted_registry,
        restarted_ctx.clone(),
        serde_json::json!({"action": "list", "cursor": c1, "projectId": "proj-1"}),
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidCursor));

    let all_after_restart = invoke_list(
        &restarted_registry,
        restarted_ctx,
        serde_json::json!({"action": "list", "projectId": "proj-1", "limit": 10}),
    )
    .await
    .unwrap();
    assert_eq!(
        all_after_restart
            .data
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ws2-s", "target-a", "target-b", "target-fork", "caller-1"]
    );
}

#[tokio::test]
async fn budget_stops_page_before_7500_payload_and_10000_serialized_without_skipping() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_session_control(Arc::new(WorkerSessionToolControl::for_test(store.clone())));

    let mut expected = BTreeSet::new();
    for index in 0..120 {
        let id = format!("session-budget-{index:04}-{}", "x".repeat(90));
        expected.insert(id.clone());
        let ctx = session_ctx(&id, "alice", "ws-1");
        seed_run(
            &store,
            &ctx,
            "t1",
            Some("proj-1"),
            SessionTreeIdentity::Primary,
            42,
            index % 2 == 0,
        )
        .await;
    }

    let caller = session_ctx("caller-budget", "alice", "ws-1");
    expected.insert("caller-budget".into());
    seed_run(
        &store,
        &caller,
        "turn-live",
        Some("proj-1"),
        SessionTreeIdentity::Primary,
        1,
        true,
    )
    .await;

    for tool_result_max_bytes in [4096, 10000] {
        let config = talos_config::AgentKernelConfig {
            tool_result_max_bytes,
            ..Default::default()
        };
        let ctx = registry
            .build_context("caller-budget", "alice", Some(Arc::new(config)))
            .with_turn_id("turn-live")
            .with_agent_id("agent-1");
        let mut cursor: Option<String> = None;
        let mut seen = Vec::new();
        let mut pages = 0;
        loop {
            let args = match &cursor {
                Some(c) => serde_json::json!({"action": "list", "cursor": c, "limit": 100}),
                None => serde_json::json!({"action": "list", "limit": 100}),
            };
            let page = invoke_list(&registry, ctx.clone(), args).await.unwrap();
            assert!(!page.data.is_empty());
            seen.extend(page.data.into_iter().map(|item| item.session_id));
            pages += 1;
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert!(pages >= 2, "121 long sessions must split across pages");
        assert_eq!(seen.len(), expected.len());
        let seen_set: BTreeSet<String> = seen.into_iter().collect();
        assert_eq!(seen_set, expected);
    }
}

#[tokio::test]
async fn isolated_talos_worker_wires_session_tool_without_callbacks() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default().with_runtime_paths(TalosPaths::from_home(dir.path().to_owned()));

    let worker = TalosWorker::build(
        config,
        TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();

    let s1 = session_ctx("worker-s1", "alice", "default");
    seed_run(
        &worker.execution_store(),
        &s1,
        "turn-1",
        Some("proj-w"),
        SessionTreeIdentity::Primary,
        10,
        true,
    )
    .await;

    let registry = worker.tool_registry();
    let ctx = caller_context(&registry, "worker-s1", "alice", "turn-1");
    let page = invoke_list(&registry, ctx, serde_json::json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(
        page.data,
        vec![talos_types::SessionToolListItem {
            session_id: "worker-s1".into(),
            has_active_turn: true,
        }]
    );
    assert_eq!(page.next_cursor, None);
    worker.shutdown().await.unwrap();
}

#[path = "session_tool/send_tests.rs"]
mod send_tests;
